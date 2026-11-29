use std::collections::BTreeSet;

use reqwest::Url;

use crate::notion::{NotionAssignmentPage, normalize_data_source_id};

use super::{Change, DescriptionChange, FieldHoldReason, HoldReason, LabelChange, MappingSettings};

const MAX_TITLE: usize = 500;
const MAX_DESCRIPTION: usize = 16_383;
const MAX_LABEL_NAME: usize = 60;
const MAX_LABELS: usize = 100;
const LINK_PREFIX: &str = "[Notionで開く](";

pub(super) fn content(page: &NotionAssignmentPage) -> Result<String, HoldReason> {
    if page.title.trim().is_empty() {
        return Err(HoldReason::EmptyTitle);
    }
    let title = if let [course] = page.courses.as_slice()
        && let Some(name) = course
            .title
            .as_deref()
            .filter(|name| !name.trim().is_empty())
    {
        let prefix = format!("【{name}】");
        if page.title.starts_with(&prefix) {
            page.title.clone()
        } else {
            format!("{prefix}{}", page.title)
        }
    } else {
        page.title.clone()
    };
    if title.chars().count() > MAX_TITLE {
        return Err(HoldReason::TitleTooLong);
    }
    Ok(title)
}

pub(super) fn priority(
    page: &NotionAssignmentPage,
    settings: &MappingSettings,
) -> Result<Option<u8>, FieldHoldReason> {
    match &page.priority {
        None => Ok(settings.empty_priority),
        Some(option) => settings
            .priority_by_option_id
            .get(&option.id)
            .copied()
            .map(Some)
            .ok_or(FieldHoldReason::UnknownPriorityOption),
    }
}

pub(super) fn course_labels(
    page: &NotionAssignmentPage,
) -> Result<BTreeSet<String>, FieldHoldReason> {
    let mut labels = BTreeSet::new();
    for course in &page.courses {
        let title = course
            .title
            .as_ref()
            .filter(|title| !title.trim().is_empty())
            .ok_or(FieldHoldReason::UnresolvedCourse)?;
        labels.insert(title.clone());
    }
    validate_labels(&labels)?;
    Ok(labels)
}

pub(super) fn label_change(
    current: &[String],
    owned: &BTreeSet<String>,
    desired: &BTreeSet<String>,
) -> Result<Option<LabelChange>, FieldHoldReason> {
    let before: BTreeSet<_> = current.iter().cloned().collect();
    if before.len() != current.len() {
        return Err(FieldHoldReason::AmbiguousLabelOwnership);
    }
    validate_labels(&before)?;
    validate_labels(owned)?;
    let desired_keys = label_keys(desired);
    let owned_keys = label_keys(owned);
    let mut managed = BTreeSet::new();
    let mut after = BTreeSet::new();
    for label in &before {
        let key = label.to_lowercase();
        if owned.contains(label) {
            if desired_keys.contains(&key) {
                // Retain the confirmed casing if the desired change is case-only.
                managed.insert(label.clone());
            }
        } else if desired_keys.contains(&key) || owned_keys.contains(&key) {
            return Err(FieldHoldReason::AmbiguousLabelOwnership);
        } else {
            after.insert(label.clone());
        }
    }
    let retained_keys = label_keys(&managed);
    managed.extend(
        desired
            .iter()
            .filter(|name| !retained_keys.contains(&name.to_lowercase()))
            .cloned(),
    );
    after.extend(managed.iter().cloned());
    validate_labels(&after)?;
    Ok((before != after).then_some(LabelChange {
        value: Change { before, after },
        managed_after_confirmation: managed,
    }))
}

pub(super) fn observed_owned_labels(
    current: &[String],
    owned: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    let observed: BTreeSet<_> = current.iter().cloned().collect();
    if observed.len() != current.len()
        || validate_labels(&observed).is_err()
        || validate_labels(owned).is_err()
    {
        return None;
    }
    Some(owned.intersection(&observed).cloned().collect())
}

fn validate_labels(labels: &BTreeSet<String>) -> Result<(), FieldHoldReason> {
    if labels.len() > MAX_LABELS {
        return Err(FieldHoldReason::TooManyLabels);
    }
    if labels.iter().any(|label| {
        label.trim().is_empty()
            || label.trim() != label
            || label.chars().count() > MAX_LABEL_NAME
            || label.chars().any(char::is_control)
    }) {
        return Err(FieldHoldReason::InvalidLabel);
    }
    if label_keys(labels).len() != labels.len() {
        return Err(FieldHoldReason::AmbiguousLabelOwnership);
    }
    Ok(())
}

fn label_keys(labels: &BTreeSet<String>) -> BTreeSet<String> {
    labels.iter().map(|label| label.to_lowercase()).collect()
}

pub(super) fn page_link(page: &NotionAssignmentPage) -> Result<String, FieldHoldReason> {
    if !matches_page_url(&page.page_url, &page.page_id, true) {
        return Err(FieldHoldReason::InvalidPageUrl);
    }
    let compact_id = page.page_id.replace('-', "");
    Ok(format!("{LINK_PREFIX}https://www.notion.so/{compact_id})"))
}

fn matches_page_url(raw: &str, page_id: &str, from_api: bool) -> bool {
    let Some((authority, path)) = raw
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    // Check the original authority too, including empty userinfo and ports the parser removes.
    if !authority
        .strip_suffix(":443")
        .unwrap_or(authority)
        .eq_ignore_ascii_case(host)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let Some(mut parts) = url.path_segments() else {
        return false;
    };
    // Reject empty and dot segments before accepting a path normalized by the parser.
    let original_parts = path.split('/');
    if original_parts.clone().any(str::is_empty) || original_parts.count() != parts.clone().count()
    {
        return false;
    }
    let Some(last) = parts.next_back() else {
        return false;
    };
    match host {
        "notion.so" | "www.notion.so" => {}
        "app.notion.com" if from_api && parts.eq(["p"]) => {
            if last
                .as_bytes()
                .windows(3)
                .any(|part| part.eq_ignore_ascii_case(b"%2f") || part.eq_ignore_ascii_case(b"%5c"))
            {
                return false;
            }
        }
        _ => return false,
    }
    // A Notion page may be addressed by its ID alone or by a slug ending in the ID.
    [32, 36].into_iter().any(|size| {
        let Some(start) = last.len().checked_sub(size) else {
            return false;
        };
        (start == 0 || (start > 1 && last.as_bytes()[start - 1] == b'-'))
            && last
                .get(start..)
                .and_then(normalize_data_source_id)
                .as_deref()
                == Some(page_id)
    })
}

pub(super) fn is_page_link_line(line: &str, page_id: &str) -> bool {
    line.strip_prefix(LINK_PREFIX)
        .and_then(|value| value.strip_suffix(')'))
        .is_some_and(|url| matches_page_url(url, page_id, false))
}

/// Detect a managed link as a dependency, without using it to infer ownership.
pub(super) fn linked_page_id(line: &str) -> Option<String> {
    let url = line.strip_prefix(LINK_PREFIX)?.strip_suffix(')')?;
    let last = url.rsplit('/').next()?;
    [32, 36].into_iter().find_map(|size| {
        let id = normalize_data_source_id(last.get(last.len().checked_sub(size)?..)?)?;
        matches_page_url(url, &id, false).then_some(id)
    })
}

pub(super) fn description_change(
    current: &str,
    previous: Option<&str>,
    desired: String,
    page_id: &str,
) -> Result<Option<DescriptionChange>, FieldHoldReason> {
    let occurrences = current.match_indices(LINK_PREFIX).count();
    let after = match previous {
        Some(previous) => {
            if occurrences != 1 || !is_page_link_line(previous, page_id) {
                return Err(FieldHoldReason::AmbiguousDescription);
            }
            let mut start = 0;
            let Some(offset) = current.split_inclusive('\n').find_map(|line| {
                let matches = line.trim_end_matches(['\r', '\n']) == previous;
                let offset = start;
                start += line.len();
                matches.then_some(offset)
            }) else {
                return Err(FieldHoldReason::AmbiguousDescription);
            };
            if desired == previous {
                return Ok(None);
            }
            let mut description = current.to_owned();
            description.replace_range(offset..offset + previous.len(), &desired);
            description
        }
        None if occurrences != 0 => return Err(FieldHoldReason::AmbiguousDescription),
        None if current.is_empty() => desired.clone(),
        None => format!("{current}\n\n{desired}"),
    };
    if after.chars().count() > MAX_DESCRIPTION {
        return Err(FieldHoldReason::DescriptionTooLong);
    }
    Ok(Some(DescriptionChange {
        value: Change {
            before: current.to_owned(),
            after,
        },
        managed_line_after_confirmation: desired,
    }))
}
