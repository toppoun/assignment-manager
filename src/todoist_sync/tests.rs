use chrono::{DateTime, NaiveDate};

use crate::{
    notion::{NotionAssignmentPage, NotionCourseReference, NotionReadOption},
    todoist::{DueDate, ProjectVisibility, TaskDue},
};

use super::*;

#[path = "integrated/tests.rs"]
mod integrated_tests;

const ACCOUNT: &str = "Account";
const PROJECT: &str = "University";
const SOURCE: &str = "00000000-0000-4000-8000-000000000900";
const COURSES: &str = "00000000-0000-4000-8000-000000000901";

fn id(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn url(n: usize) -> String {
    format!(
        "https://www.notion.so/Assignment-{}",
        id(n).replace('-', "")
    )
}

fn link(n: usize) -> String {
    format!(
        "[Notionで開く](https://www.notion.so/{})",
        id(n).replace('-', "")
    )
}

fn page(n: usize, title: &str) -> NotionAssignmentPage {
    NotionAssignmentPage {
        page_id: id(n),
        title: title.into(),
        deadline: None,
        deadline_offset: None,
        status: None,
        completed: Some(false),
        priority: None,
        courses: Vec::new(),
        notes: "private synthetic note".into(),
        submission_url: Some("https://synthetic.invalid/private".into()),
        page_url: url(n),
        source: None,
        sync_key: None,
        last_edited_time: "2026-11-28T00:00:00Z".parse().unwrap(),
        diagnostics: Vec::new(),
    }
}

fn course(n: usize, title: Option<&str>) -> NotionCourseReference {
    NotionCourseReference {
        page_id: id(1000 + n),
        title: title.map(str::to_owned),
    }
}

fn task(task_id: &str, n: usize, title: &str) -> Task {
    Task {
        id: task_id.into(),
        user_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        content: title.into(),
        description: link(n),
        labels: Vec::new(),
        priority: 1,
        due: None,
        checked: false,
        is_deleted: false,
        parent_id: None,
        section_id: None,
        updated_at: None,
        completed_at: None,
    }
}

fn binding(n: usize, task_id: &str, title: &str) -> Binding {
    Binding {
        page_id: id(n),
        task_id: task_id.into(),
        managed: ManagedFields {
            content: Some(title.into()),
            due: Some(None),
            priority: Some(1),
            description_line: Some(link(n)),
            labels: BTreeSet::new(),
        },
    }
}

fn labels(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn date() -> NaiveDate {
    "2026-11-28".parse().unwrap()
}

fn due(date: DueDate) -> Option<TaskDue> {
    Some(TaskDue {
        date,
        timezone: None,
        is_recurring: false,
    })
}

struct Scenario {
    target: SyncTarget,
    notion: NotionAssignmentSnapshot,
    account: Account,
    project: Project,
    tasks: Vec<Task>,
    moved: Vec<ConfirmedMove>,
    state: SyncState,
    settings: MappingSettings,
    limits: ChangeLimits,
}

impl Scenario {
    fn new(pages: Vec<NotionAssignmentPage>) -> Self {
        let target = SyncTarget {
            notion_data_source_id: SOURCE.into(),
            todoist_account_id: ACCOUNT.into(),
            todoist_project_id: PROJECT.into(),
        };
        Self {
            notion: NotionAssignmentSnapshot {
                assignments_data_source_id: SOURCE.into(),
                courses_data_source_id: COURSES.into(),
                assignments: pages,
            },
            account: Account { id: ACCOUNT.into() },
            project: Project {
                id: PROJECT.into(),
                is_archived: false,
                is_deleted: false,
                is_frozen: false,
                is_shared: false,
                visibility: ProjectVisibility::Private,
                workspace_id: None,
                inbox_project: Some(false),
            },
            state: SyncState {
                target: target.clone(),
                bindings: Vec::new(),
                pending_page_ids: BTreeSet::new(),
            },
            target,
            tasks: Vec::new(),
            moved: Vec::new(),
            settings: MappingSettings::default(),
            limits: ChangeLimits {
                create: 50,
                update: 50,
            },
        }
    }

    fn bound(page: NotionAssignmentPage) -> Self {
        let mut scenario = Self::new(vec![page]);
        scenario.tasks.push(task("TaskA", 1, "元の課題"));
        scenario
            .state
            .bindings
            .push(binding(1, "TaskA", "元の課題"));
        scenario
    }

    fn input(&self) -> PlanInput<'_> {
        PlanInput {
            target: &self.target,
            notion: Some(&self.notion),
            todoist: Some(TodoistSnapshot {
                account: &self.account,
                project: &self.project,
                active_tasks: &self.tasks,
                confirmed_moves: &self.moved,
            }),
            state: &self.state,
            settings: &self.settings,
            limits: self.limits,
        }
    }

    fn plan(&self) -> SyncPlan {
        plan_sync(self.input()).unwrap()
    }
}

fn create(entry: &PlanEntry) -> &CreateFields {
    let PlanAction::Create(fields) = &entry.action else {
        panic!("expected Create, got {:?}", entry.action);
    };
    fields
}

fn update(entry: &PlanEntry) -> &UpdateFields {
    let PlanAction::Update(fields) = &entry.action else {
        panic!("expected Update, got {:?}", entry.action);
    };
    fields
}

fn held(field: Field, reason: FieldHoldReason) -> HeldField {
    HeldField { field, reason }
}

#[test]
fn titles_add_the_current_course_prefix_without_rewriting_the_saved_title() {
    let cases = [
        ("課題", vec![course(1, Some("算法"))], "【算法】課題"),
        (
            "【算法】課題",
            vec![course(1, Some("算法"))],
            "【算法】課題",
        ),
        (
            "【旧授業】課題",
            vec![course(1, Some("新授業"))],
            "【新授業】【旧授業】課題",
        ),
        ("課題", vec![], "課題"),
        (
            "課題",
            vec![course(1, Some("A")), course(2, Some("B"))],
            "課題",
        ),
        ("課題", vec![course(1, None)], "課題"),
    ];
    for (saved, courses, expected) in cases {
        let unresolved = courses.iter().any(|course| course.title.is_none());
        let mut assignment = page(1, saved);
        assignment.courses = courses;
        let scenario = Scenario::new(vec![assignment]);
        let plan = scenario.plan();
        assert_eq!(create(&plan.entries[0]).content, expected);
        assert_eq!(scenario.notion.assignments[0].title, saved);
        if unresolved {
            assert_eq!(
                plan.entries[0].held_fields,
                [held(Field::Labels, FieldHoldReason::UnresolvedCourse)]
            );
        }
    }
}

#[test]
fn title_limit_is_checked_after_prefixing_and_counts_unicode_characters() {
    let blank = page(1, "　 \t");
    let mut long = page(2, &"課".repeat(498));
    long.courses = vec![course(1, Some("A"))];
    let exact = page(3, &"課".repeat(500));
    let plan = Scenario::new(vec![blank, long, exact]).plan();
    assert_eq!(
        plan.entries[0].action,
        PlanAction::Held(HoldReason::EmptyTitle)
    );
    assert_eq!(
        plan.entries[1].action,
        PlanAction::Held(HoldReason::TitleTooLong)
    );
    assert_eq!(create(&plan.entries[2]).content.chars().count(), 500);
}

#[test]
fn create_uses_notion_identity_even_when_a_manual_task_has_the_same_fields() {
    let mut assignment = page(1, "手動課題");
    assignment.deadline = Some(Deadline::DateOnly(date()));
    let mut scenario = Scenario::new(vec![assignment]);
    let mut manual = task("Manual", 1, "手動課題");
    manual.due = due(DueDate::DateOnly(date()));
    scenario.tasks.push(manual);
    let plan = scenario.plan();
    let entry = &plan.entries[0];
    assert_eq!(entry.page_id, id(1));
    assert!(entry.task_id.is_none());
    assert_eq!(create(entry).due, Some(Deadline::DateOnly(date())));
    assert_eq!(create(entry).description, link(1));
    assert_eq!(
        plan.counts,
        PlanCounts {
            create: 1,
            ..PlanCounts::default()
        }
    );
}

#[test]
fn only_differing_managed_fields_are_updated_and_a_local_edit_is_held() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    assert_eq!(scenario.plan().entries[0].action, PlanAction::Unchanged);
    scenario.notion.assignments[0].title = "更新後".into();
    let plan = scenario.plan();
    assert_eq!(
        update(&plan.entries[0]),
        &UpdateFields {
            content: Some(Change {
                before: "元の課題".into(),
                after: "更新後".into()
            }),
            ..UpdateFields::default()
        }
    );
    scenario.notion.assignments[0].deadline = Some(Deadline::DateOnly(date()));
    let plan = scenario.plan();
    assert_eq!(
        update(&plan.entries[0]).due.as_ref().unwrap().after,
        Some(Deadline::DateOnly(date()))
    );
    scenario.tasks[0].content = "Todoist で編集".into();
    let plan = scenario.plan();
    assert!(update(&plan.entries[0]).content.is_none());
    assert_eq!(
        plan.entries[0].held_fields,
        [held(Field::Content, FieldHoldReason::TodoistEdited)]
    );
}

#[test]
fn dates_keep_their_kind_and_fixed_dates_compare_by_instant() {
    let at: DateTime<_> = "2026-11-28T03:00:00Z".parse().unwrap();
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    scenario.notion.assignments[0].deadline = Some(Deadline::DateTime(at));
    scenario.notion.assignments[0].deadline_offset = chrono::FixedOffset::east_opt(9 * 3600);
    assert_eq!(
        update(&scenario.plan().entries[0])
            .due
            .as_ref()
            .unwrap()
            .after,
        Some(Deadline::DateTime(at))
    );
    scenario.tasks[0].due = due(DueDate::Fixed("2026-11-28T12:00:00+09:00".parse().unwrap()));
    scenario.state.bindings[0].managed.due = Some(Some(Deadline::DateTime(at)));
    assert_eq!(scenario.plan().entries[0].action, PlanAction::Unchanged);
    scenario.notion.assignments[0].deadline = Some(Deadline::DateOnly(date()));
    let plan = scenario.plan();
    assert_eq!(
        update(&plan.entries[0]).due.as_ref().unwrap(),
        &Change {
            before: Some(Deadline::DateTime(at)),
            after: Some(Deadline::DateOnly(date())),
        }
    );
    scenario.tasks[0].due = due(DueDate::Floating("2026-11-28T03:00:00".parse().unwrap()));
    let plan = scenario.plan();
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    assert_eq!(
        plan.entries[0].held_fields,
        [held(Field::Due, FieldHoldReason::FloatingDue)]
    );
}

#[test]
fn due_clear_is_visible_and_disabled_by_default() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    scenario.tasks[0].due = due(DueDate::DateOnly(date()));
    scenario.state.bindings[0].managed.due = Some(Some(Deadline::DateOnly(date())));
    let candidate = Change {
        before: Some(Deadline::DateOnly(date())),
        after: None,
    };
    let plan = scenario.plan();
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    assert_eq!(
        plan.entries[0].held_fields,
        [held(
            Field::Due,
            FieldHoldReason::DueClearUnverified {
                candidate: Change {
                    before: candidate.before.clone(),
                    after: None
                }
            }
        )]
    );
    scenario.settings.allow_due_clear = true;
    assert_eq!(
        update(&scenario.plan().entries[0]).due.as_ref(),
        Some(&candidate)
    );
}

#[test]
fn priority_is_mapped_by_id_and_unknown_or_empty_values_do_not_overwrite() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    scenario
        .settings
        .priority_by_option_id
        .insert("priority-id".into(), 4);
    scenario.notion.assignments[0].priority = Some(NotionReadOption {
        id: "priority-id".into(),
        name: "改名済み".into(),
    });
    assert_eq!(
        update(&scenario.plan().entries[0]).priority,
        Some(Change {
            before: 1,
            after: 4
        })
    );
    scenario.notion.assignments[0].priority.as_mut().unwrap().id = "unknown".into();
    let plan = scenario.plan();
    assert_eq!(
        plan.entries[0].held_fields,
        [held(
            Field::Priority,
            FieldHoldReason::UnknownPriorityOption
        )]
    );
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    scenario.notion.assignments[0].priority = None;
    assert_eq!(scenario.plan().entries[0].action, PlanAction::Unchanged);
    scenario.settings.empty_priority = Some(2);
    assert_eq!(
        update(&scenario.plan().entries[0]).priority,
        Some(Change {
            before: 1,
            after: 2
        })
    );
    scenario.settings.empty_priority = Some(5);
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::InvalidMappingSettings)
    );
}

#[test]
fn previous_label_ownership_controls_removals_and_manual_labels_are_kept() {
    let mut assignment = page(1, "元の課題");
    assignment.courses = vec![course(1, Some("新授業")), course(2, Some("第二授業"))];
    let mut scenario = Scenario::bound(assignment);
    scenario.state.bindings[0].managed.labels = labels(&["消えたラベル", "旧授業"]);
    scenario.tasks[0].labels = vec!["手動".into(), "旧授業".into()];
    let plan = scenario.plan();
    let entry = &plan.entries[0];
    assert_eq!(entry.observed_managed_labels, Some(labels(&["旧授業"])));
    assert_eq!(
        update(entry).labels.as_ref(),
        Some(&LabelChange {
            value: Change {
                before: labels(&["手動", "旧授業"]),
                after: labels(&["手動", "新授業", "第二授業"])
            },
            managed_after_confirmation: labels(&["新授業", "第二授業"]),
        })
    );
    scenario.notion.assignments[0].courses[1].title = None;
    let plan = scenario.plan();
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    assert_eq!(
        plan.entries[0].held_fields,
        [held(Field::Labels, FieldHoldReason::UnresolvedCourse)]
    );
}

#[test]
fn unowned_matching_labels_are_ambiguous_even_for_alternate_casing() {
    let mut assignment = page(1, "元の課題");
    assignment.courses = vec![course(1, Some("Algorithms"))];
    let mut scenario = Scenario::bound(assignment);
    for labels in [vec!["Algorithms".into()], vec!["algorithms".into()]] {
        scenario.tasks[0].labels = labels;
        let plan = scenario.plan();
        assert!(update(&plan.entries[0]).labels.is_none());
        assert_eq!(
            plan.entries[0].observed_managed_labels,
            Some(BTreeSet::new())
        );
        assert_eq!(
            plan.entries[0].held_fields,
            [held(
                Field::Labels,
                FieldHoldReason::AmbiguousLabelOwnership
            )]
        );
    }
}

#[test]
fn labels_deduplicate_exact_names_and_validate_names_and_capacity() {
    let mut assignment = page(1, "元の課題");
    assignment.courses = vec![course(1, Some("同名")), course(2, Some("同名"))];
    let plan = Scenario::new(vec![assignment.clone()]).plan();
    assert_eq!(create(&plan.entries[0]).labels, labels(&["同名"]));
    assignment.courses[0].title = Some("授".repeat(61));
    let plan = Scenario::new(vec![assignment.clone()]).plan();
    assert_eq!(
        plan.entries[0].held_fields,
        [held(Field::Labels, FieldHoldReason::InvalidLabel)]
    );
    assignment.courses[0].title = Some("新授業".into());
    let mut scenario = Scenario::bound(assignment);
    scenario.tasks[0].labels = (0..100).map(|index| format!("manual-{index}")).collect();
    let plan = scenario.plan();
    assert_eq!(
        plan.entries[0].held_fields,
        [held(Field::Labels, FieldHoldReason::TooManyLabels)]
    );
    scenario.tasks[0].labels = vec!["manual".into(), "manual".into()];
    let plan = scenario.plan();
    assert_eq!(
        plan.entries[0].held_fields,
        [held(
            Field::Labels,
            FieldHoldReason::AmbiguousLabelOwnership
        )]
    );
}

#[test]
fn links_are_scoped_to_the_notion_page_and_credentials_are_never_forwarded() {
    let mut assignment = page(1, "元の課題");
    assignment.page_url = format!("https://notion.so/Slug-(safe)-{}", id(1));
    let plan = Scenario::new(vec![assignment.clone()]).plan();
    assert_eq!(create(&plan.entries[0]).description, link(1));
    for bad_url in [
        "javascript:alert(1)".into(),
        url(2),
        url(1).replace("www.notion.so", "www.notion.so.example.invalid"),
        url(1).replace("www.notion.so", "token@www.notion.so"),
        url(1).replace("www.notion.so", "@www.notion.so"),
        url(1).replace("www.notion.so", "www.notion.so:8443"),
        url(1).replace("www.notion.so/", "www.notion.so/extra/../"),
        format!("{}?token=synthetic", url(1)),
        format!("{}#token=synthetic", url(1)),
    ] {
        assignment.page_url = bad_url;
        let plan = Scenario::new(vec![assignment.clone()]).plan();
        assert_eq!(
            plan.entries[0].action,
            PlanAction::Held(HoldReason::InvalidPageUrl)
        );
        let plan = Scenario::bound(assignment.clone()).plan();
        assert_eq!(
            plan.entries[0].held_fields,
            [held(Field::Description, FieldHoldReason::InvalidPageUrl)]
        );
        assert!(!format!("{plan:?}").contains("token=synthetic"));
    }
}

#[test]
fn notion_page_url_formats_produce_the_same_managed_link() {
    let page_id = id(1);
    let compact = page_id.replace('-', "");
    let mut assignment = page(1, "Synthetic Assignment A");
    for url in [
        format!("https://app.notion.com/p/Synthetic-Assignment-A-{compact}"),
        format!("https://app.notion.com/p/試験-課題-{compact}"),
        format!("https://app.notion.com/p/{compact}"),
        format!("https://app.notion.com/p/{page_id}"),
        format!("https://notion.so:443/Synthetic-Assignment-A-{page_id}"),
        format!("https://www.notion.so/SyntheticWorkspace/{compact}"),
        format!("https://www.notion.so/{compact}"),
    ] {
        assignment.page_url = url;
        assert_eq!(
            super::mapping::page_link(&assignment),
            Ok(link(1)),
            "{}",
            assignment.page_url
        );
    }
}

#[test]
fn notion_app_page_urls_reject_invalid_authorities_paths_and_page_ids() {
    let compact = id(1).replace('-', "");
    let other = id(2).replace('-', "");
    let mut assignment = page(1, "Synthetic Assignment A");
    for url in [
        format!("https://app.notion.com/p/Synthetic-Assignment-A-{other}"),
        format!("https://app.notion.com/p/{other}"),
        format!(
            "https://app.notion.com/p/Synthetic-Assignment-A-{}g",
            &compact[..31]
        ),
        format!("https://app.notion.com/p/Synthetic-Assignment-A-{compact}0"),
        format!("https://app.notion.com/p/Synthetic-Assignment-A{compact}"),
        format!("https://app.notion.com/p/-{compact}"),
        format!("https://app.notion.com/{compact}"),
        format!("https://app.notion.com/pages/{compact}"),
        format!("https://app.notion.com/p/{compact}/"),
        format!("https://app.notion.com/p/extra/{compact}"),
        format!("https://app.notion.com/p//{compact}"),
        format!("https://app.notion.com/p/extra/../{compact}"),
        format!("https://app.notion.com/extra/%2e%2e/p/{compact}"),
        format!("https://app.notion.com/p/Synthetic%2fAssignment-{compact}"),
        format!("https://app.notion.com/p/Synthetic%5CAssignment-{compact}"),
        format!("https://app.notion.com.example.invalid/p/{compact}"),
        format!("https://workspace.app.notion.com/p/{compact}"),
        format!("http://app.notion.com/p/{compact}"),
        format!("https://synthetic:secret@app.notion.com/p/{compact}"),
        format!("https://@app.notion.com/p/{compact}"),
        format!("https://app.notion.com:8443/p/{compact}"),
        format!("https://app.notion.com:/p/{compact}"),
        format!("https://app.notion.com/p/{compact}?synthetic"),
        format!("https://app.notion.com/p/{compact}#synthetic"),
    ] {
        assignment.page_url = url;
        assert_eq!(
            super::mapping::page_link(&assignment),
            Err(FieldHoldReason::InvalidPageUrl),
            "{}",
            assignment.page_url
        );
    }
}

#[test]
fn notion_app_page_url_keeps_existing_managed_description_ownership() {
    let mut assignment = page(1, "元の課題");
    assignment.page_url = format!(
        "https://app.notion.com/p/Synthetic-Assignment-A-{}",
        id(1).replace('-', "")
    );
    let app_link = format!("[Notionで開く]({})", assignment.page_url);
    let mut scenario = Scenario::bound(assignment);
    scenario.tasks[0].description = format!("手動の説明\r\n{}", link(1));
    let plan = scenario.plan();
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    assert!(plan.entries[0].held_fields.is_empty());

    // A new API URL is not evidence that a description line was issued by the sync.
    scenario.state.bindings[0].managed.description_line = Some(app_link.clone());
    scenario.tasks[0].description = app_link;
    assert_eq!(
        scenario.plan().entries[0].held_fields,
        [held(
            Field::Description,
            FieldHoldReason::AmbiguousDescription
        )]
    );
}

#[test]
fn descriptions_replace_one_owned_line_or_append_without_losing_user_text() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    let old = format!("[Notionで開く]({})", url(1));
    scenario.state.bindings[0].managed.description_line = Some(old.clone());
    scenario.tasks[0].description = format!("手動の冒頭\r\n{old}\r\n手動の末尾  ");
    let plan = scenario.plan();
    let description = update(&plan.entries[0]).description.as_ref().unwrap();
    assert_eq!(description.value.before, scenario.tasks[0].description);
    assert_eq!(
        description.value.after,
        format!("手動の冒頭\r\n{}\r\n手動の末尾  ", link(1))
    );
    assert_eq!(description.managed_line_after_confirmation, link(1));
    scenario.state.bindings[0].managed.description_line = None;
    scenario.tasks[0].description = "手動の説明  ".into();
    let plan = scenario.plan();
    assert_eq!(
        update(&plan.entries[0])
            .description
            .as_ref()
            .unwrap()
            .value
            .after,
        format!("手動の説明  \n\n{}", link(1))
    );
}

#[test]
fn missing_edited_or_duplicated_description_lines_are_held() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    for text in [
        "手動の説明".into(),
        format!("inline {}", link(1)),
        format!("{}\n{}", link(1), link(1)),
        link(1).replace("notion.so", "notion.so.example.invalid"),
    ] {
        scenario.tasks[0].description = text;
        let plan = scenario.plan();
        assert_eq!(
            plan.entries[0].held_fields,
            [held(
                Field::Description,
                FieldHoldReason::AmbiguousDescription
            )]
        );
    }
    scenario.state.bindings[0].managed.description_line = None;
    scenario.tasks[0].description = link(1);
    assert_eq!(
        scenario.plan().entries[0].held_fields,
        [held(
            Field::Description,
            FieldHoldReason::AmbiguousDescription
        )]
    );
    scenario.tasks[0].description = "手".repeat(16_383);
    assert_eq!(
        scenario.plan().entries[0].held_fields,
        [held(
            Field::Description,
            FieldHoldReason::DescriptionTooLong
        )]
    );
}

#[test]
fn missing_or_pending_rows_do_not_recreate_tasks_and_completed_rows_stay_held_or_skipped() {
    let mut scenario = Scenario::new((1..=6).map(|n| page(n, "課題")).collect());
    scenario.notion.assignments[0].completed = Some(true);
    scenario.notion.assignments[1].completed = None;
    scenario.notion.assignments[5].completed = Some(true);
    scenario.state.pending_page_ids.insert(id(3));
    scenario.state.bindings = vec![
        binding(4, "Missing", "課題"),
        binding(5, "Moved", "課題"),
        binding(6, "Completed", "課題"),
        binding(7, "MissingNotion", "課題"),
    ];
    scenario.moved.push(ConfirmedMove {
        task_id: "Moved".into(),
        project_id: "Other".into(),
    });
    let plan = scenario.plan();
    let actions = plan
        .entries
        .into_iter()
        .map(|entry| entry.action)
        .collect::<Vec<_>>();
    assert_eq!(
        actions,
        [
            PlanAction::Skipped(SkipReason::CompletedUnlinked),
            PlanAction::Held(HoldReason::CompletionUnknown),
            PlanAction::Held(HoldReason::PendingOperation),
            PlanAction::Held(HoldReason::TaskNotObserved),
            PlanAction::Held(HoldReason::TaskMoved),
            PlanAction::Held(HoldReason::CompletedRequiresStateCheck),
            PlanAction::Held(HoldReason::NotionPageNotObserved),
        ]
    );
}

#[test]
fn recurring_and_nested_todoist_tasks_are_held_including_manual_children() {
    let mut scenario = Scenario::bound(page(1, "更新候補"));
    scenario.tasks[0].due = Some(TaskDue {
        date: DueDate::DateOnly(date()),
        timezone: None,
        is_recurring: true,
    });
    assert_eq!(
        scenario.plan().entries[0].action,
        PlanAction::Held(HoldReason::RecurringTask)
    );
    scenario.tasks[0].due = None;
    scenario.tasks[0].parent_id = Some("OtherTask".into());
    assert_eq!(
        scenario.plan().entries[0].action,
        PlanAction::Held(HoldReason::Subtask)
    );
    scenario.tasks[0].parent_id = None;
    let mut manual_child = task("ManualChild", 2, "手動の子タスク");
    manual_child.parent_id = Some("TaskA".into());
    scenario.tasks.push(manual_child);
    assert_eq!(
        scenario.plan().entries[0].action,
        PlanAction::Held(HoldReason::HasSubtasks)
    );
}

#[test]
fn incomplete_or_wrong_scope_inputs_do_not_produce_plans() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    let mut input = scenario.input();
    input.notion = None;
    assert_eq!(plan_sync(input).err(), Some(PlanError::IncompleteNotion));
    let mut input = scenario.input();
    input.todoist = None;
    assert_eq!(plan_sync(input).err(), Some(PlanError::IncompleteTodoist));
    scenario.account.id = "Wrong".into();
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ScopeMismatch)
    );
    scenario.account.id = ACCOUNT.into();
    scenario.tasks[0].user_id = "Wrong".into();
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ScopeMismatch)
    );
    scenario.tasks[0].user_id = ACCOUNT.into();
    scenario.tasks[0].project_id = "Wrong".into();
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ScopeMismatch)
    );
    scenario.tasks[0].project_id = PROJECT.into();
    scenario.state.target.todoist_project_id = "Wrong".into();
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ScopeMismatch)
    );
    scenario.state.target.todoist_project_id = PROJECT.into();
    scenario.notion.assignments_data_source_id = COURSES.into();
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ScopeMismatch)
    );
    scenario.notion.assignments_data_source_id = SOURCE.into();
    scenario.project.visibility = ProjectVisibility::Public;
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::IneligibleProject)
    );
}

#[test]
fn duplicate_and_conflicting_ownership_fail_the_whole_plan() {
    let mut scenario = Scenario::bound(page(1, "元の課題"));
    scenario.state.bindings.push(binding(2, "TaskA", "別課題"));
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::DuplicateOwnership)
    );
    scenario.state.bindings[1] = binding(1, "TaskB", "別課題");
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::DuplicateOwnership)
    );
    scenario.state.bindings.pop();
    scenario.notion.assignments.push(page(1, "重複"));
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::DuplicateNotionPage)
    );
    scenario.notion.assignments.pop();
    scenario.tasks.push(task("TaskA", 2, "重複"));
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::DuplicateTodoistTask)
    );
    scenario.tasks.pop();
    scenario.moved.push(ConfirmedMove {
        task_id: "TaskA".into(),
        project_id: "Wrong".into(),
    });
    assert_eq!(
        plan_sync(scenario.input()).err(),
        Some(PlanError::ConflictingTodoistLocation)
    );
}

#[test]
fn limits_include_manual_tasks_and_keep_the_full_preview() {
    let mut scenario = Scenario::bound(page(1, "更新候補"));
    scenario
        .notion
        .assignments
        .extend([page(2, "作成 A"), page(3, "作成 B")]);
    scenario
        .tasks
        .extend((1..299).map(|i| task(&format!("Manual{i}"), 7, "手動")));
    scenario.limits = ChangeLimits {
        create: 1,
        update: 0,
    };
    let plan = scenario.plan();
    assert!(!plan.within_limits());
    assert_eq!(
        plan.counts,
        PlanCounts {
            create: 2,
            update: 1,
            ..PlanCounts::default()
        }
    );
    assert_eq!(
        plan.exceeded_limits,
        [
            ExceededLimit::Create {
                planned: 2,
                limit: 1
            },
            ExceededLimit::Update {
                planned: 1,
                limit: 0
            },
            ExceededLimit::ProjectCapacity {
                active: 299,
                planned_creates: 2,
                limit: 300
            },
        ]
    );
    scenario.notion.assignments.pop();
    scenario.limits.update = 1;
    assert!(scenario.plan().within_limits());
}

#[test]
fn order_of_pages_tasks_bindings_courses_and_labels_does_not_change_the_plan() {
    let mut assignment = page(1, "元の課題");
    assignment.courses = vec![course(1, Some("A")), course(2, Some("B"))];
    let mut scenario = Scenario::bound(assignment);
    scenario
        .notion
        .assignments
        .extend([page(2, "第二課題"), page(3, "第三課題")]);
    scenario
        .tasks
        .extend([task("TaskB", 2, "第二課題"), task("Manual", 5, "手動")]);
    scenario.tasks[0].labels = vec!["UserB".into(), "UserA".into(), "Old".into()];
    scenario.state.bindings[0]
        .managed
        .labels
        .insert("Old".into());
    scenario
        .state
        .bindings
        .push(binding(2, "TaskB", "第二課題"));
    let expected = scenario.plan();
    scenario.tasks[0].labels.reverse();
    scenario.notion.assignments[0].courses.reverse();
    scenario.notion.assignments.reverse();
    scenario.tasks.reverse();
    scenario.state.bindings.reverse();
    assert_eq!(scenario.plan(), expected);
}
