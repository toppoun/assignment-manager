//! What a run without injected faults must look like. A request that never
//! reaches the server shows up in no failure counter, only as a difference from
//! the request model of docs/TODOIST-PERFORMANCE-PLAN.md §2.

use super::*;

/// Capacity of a project for creation (`PROJECT_CAPACITY` of the product).
const CAPACITY: usize = 300;
/// Largest number of ancestors the product reads before it holds.
const ANCESTOR_LIMIT: usize = 50;
/// The Reader and the Writer of Notion and one Todoist client.
const CLIENTS: usize = 3;

#[derive(Debug, Default, PartialEq)]
struct Expected {
    cycle: usize,
    kind: &'static str,
    notion: usize,
    todoist: usize,
    captures: usize,
    observations: usize,
    writes: usize,
    commits: usize,
    phase: Option<&'static str>,
    block: Option<&'static str>,
    within_limits: Option<bool>,
    counts: BTreeMap<String, usize>,
    bindings_after: usize,
}

fn counts(rows: &[(&str, usize)]) -> BTreeMap<String, usize> {
    rows.iter()
        .filter(|row| row.1 > 0)
        .map(|&(name, count)| (name.to_owned(), count))
        .collect()
}

fn pages(rows: usize, size: usize) -> usize {
    rows.div_ceil(size).max(1)
}

/// The expected steps of one sample, or `None` when the formulas do not apply.
fn expected(spec: &Spec) -> Option<Vec<Expected>> {
    let (create, update) = (spec.create, spec.update);
    let (done_todoist, done_notion) = (spec.complete_todoist, spec.complete_notion);
    if !spec.faults.is_empty()
        || spec.limit_complete_todoist.is_some()
        || spec.limit_complete_notion.is_some()
        || spec.baseline_pending + spec.label_revocations + spec.unresolved > 0
        || !spec.to_todoist
        || (spec.ancestors > 0 && (done_notion != 1 || !spec.to_notion))
    {
        return None;
    }
    let held_gone = spec.missing + spec.moved;
    let bound = spec.unchanged + spec.completed + held_gone + update + done_todoist + done_notion;
    let assignments = bound + create + spec.unlinked_completed;
    let courses = if spec.courses > 0 && bound + create > 0 {
        pages(spec.courses, spec.notion_page_size)
    } else {
        0
    };
    let writer = usize::from(spec.to_notion && done_notion > 0);
    let active = spec.unchanged + spec.unmanaged_tasks + update + done_todoist;
    let details = spec.completed + held_gone + done_todoist + done_notion;
    let ancestors = spec.ancestors.min(ANCESTOR_LIMIT) * done_notion;
    let executed_notion = if spec.to_notion && spec.ancestors <= ANCESTOR_LIMIT {
        done_notion
    } else {
        0
    };
    let held = held_gone + done_notion - executed_notion;
    let writes = create + update + done_todoist + executed_notion;
    let limits = spec.limits();
    let within = create <= limits.create
        && update <= limits.update
        && create <= CAPACITY.saturating_sub(active);
    let active_after = active + create - done_todoist;
    let list = pages(active, spec.todoist_page_size);
    // One write at a time changes the list; a changing page count is not modelled.
    if within && list != pages(active_after, spec.todoist_page_size) {
        return None;
    }
    // Ancestors are read only while the candidate remains.
    if ancestors > 0 && writes > 1 {
        return None;
    }
    let notion = 3 + pages(assignments, spec.notion_page_size) + courses + writer;
    let todoist = 2 + list + details + ancestors;
    let kept = spec.unchanged + spec.completed;
    // Pages that were never linked: skipped in a plan, unchanged in a report.
    let skipped = spec.unlinked_completed;
    let phase = if writes > 0 {
        "new_writes"
    } else {
        "unchanged"
    };

    let preview = |cycle, todoist, phase, within, counts, bindings_after| Expected {
        cycle,
        kind: "dry-run",
        notion,
        todoist,
        captures: 1,
        phase: Some(phase),
        within_limits: Some(within),
        counts,
        bindings_after,
        ..Expected::default()
    };
    let planned = counts(&[
        ("create", create),
        ("update", update),
        ("complete_todoist", done_todoist),
        ("complete_notion", executed_notion),
        ("unchanged", kept),
        ("skipped", skipped),
        ("held", held),
    ]);
    let mut steps = Vec::new();
    if spec.measure_status {
        steps.push(Expected {
            kind: "status",
            counts: BTreeMap::from([("bindings".into(), bound)]),
            bindings_after: bound,
            ..Expected::default()
        });
    }
    let apply = |cycle, counts| Expected {
        cycle,
        kind: "apply",
        notion,
        todoist,
        captures: 1,
        phase: Some(phase),
        counts,
        bindings_after: bound,
        ..Expected::default()
    };
    if writes == 0 {
        steps.push(preview(0, todoist, phase, within, planned, bound));
        if spec.apply_unchanged {
            steps.push(apply(
                0,
                counts(&[("unchanged", kept + skipped), ("held", held)]),
            ));
        }
    } else if !within {
        for cycle in 0..spec.max_cycles.max(1) {
            steps.push(preview(
                cycle,
                todoist,
                phase,
                false,
                planned.clone(),
                bound,
            ));
            let mut blocked = apply(
                cycle,
                counts(&[
                    ("not_executed", writes),
                    ("unchanged", kept + skipped),
                    ("held", held),
                ]),
            );
            blocked.block = Some("Limits");
            steps.push(blocked);
        }
    } else {
        steps.push(preview(0, todoist, phase, true, planned, bound));
        // Initial, one before each write and, after a creation, a final one.
        let captures = writes + 1 + usize::from(create > 0);
        // Creations run first; later captures read each new binding once.
        let reread = if create == 0 {
            0
        } else {
            create * (create - 1) / 2 + create * (writes + 1 - create)
        };
        let observations = 3 * (done_todoist + executed_notion);
        let mut sent = apply(
            0,
            counts(&[
                ("confirmed", writes),
                ("unchanged", kept + skipped),
                ("held", held),
            ]),
        );
        sent.captures = captures;
        sent.observations = observations;
        sent.writes = writes;
        sent.commits = 5 * create + 4 * (update + done_todoist + executed_notion);
        sent.notion =
            captures * notion + 3 * (done_todoist * 2 + executed_notion * 3) + executed_notion;
        sent.todoist = captures * todoist
            + reread
            + 3 * done_todoist * (3 + list)
            + 3 * executed_notion * (3 + list + ancestors)
            // A send and a readback, except that a completion is read back by
            // its observations.
            + 2 * (create + update)
            + done_todoist;
        sent.bindings_after = bound + create;
        steps.push(sent);
        let after = 2
            + pages(active_after, spec.todoist_page_size)
            + details
            + if executed_notion > 0 { 0 } else { ancestors };
        steps.push(preview(
            1,
            after,
            "unchanged",
            true,
            counts(&[
                ("unchanged", kept + writes),
                ("skipped", skipped),
                ("held", held),
            ]),
            bound + create,
        ));
    }
    Some(steps)
}

/// Differences from the expected run, or `None` when no expectation applies.
pub(super) fn check(spec: &Spec, steps: &[Step]) -> Option<Vec<String>> {
    let expected = expected(spec)?;
    let mut problems = Vec::new();
    let shape = |rows: Vec<(usize, &str)>| format!("{rows:?}");
    let wanted = shape(expected.iter().map(|e| (e.cycle, e.kind)).collect());
    let found = shape(steps.iter().map(|s| (s.cycle, s.kind)).collect());
    if wanted != found {
        problems.push(format!("steps: expected {wanted}, found {found}"));
    }
    for (want, step) in expected.iter().zip(steps) {
        let label = format!("cycle {} {}", step.cycle, step.kind);
        let (traffic, outcome) = (&step.traffic, &step.outcome);
        let mut differ = |name: &str, want: String, found: String| {
            if want != found {
                problems.push(format!("{label} {name}: expected {want}, found {found}"));
            }
        };
        let mut number = |name: &str, want: usize, found: usize| {
            differ(name, want.to_string(), found.to_string());
        };
        number("notion requests", want.notion, traffic.notion_requests);
        number("todoist requests", want.todoist, traffic.todoist_requests);
        number("captures", want.captures, traffic.captures);
        number(
            "observations",
            want.observations,
            traffic.single_observations,
        );
        number("writes arrived", want.writes, traffic.writes_arrived);
        number("writes applied", want.writes, traffic.writes_applied);
        number("duplicate writes", 0, traffic.writes_duplicate);
        number("retries", 0, traffic.retries + outcome.notion_retries);
        number("failed responses", 0, traffic.failed_responses);
        number(
            "commits",
            want.commits,
            (step.after.change_counter - step.before.change_counter) as usize,
        );
        number(
            "journaled sends",
            want.writes,
            (step.after.journaled_sends - step.before.journaled_sends) as usize,
        );
        number(
            "bindings",
            want.bindings_after,
            step.after.bindings as usize,
        );
        if traffic.connections > CLIENTS {
            differ(
                "connections",
                format!("at most {CLIENTS}"),
                traffic.connections.to_string(),
            );
        }
        // An apply report names no phase when it is blocked before one.
        if want.phase.is_some() {
            differ(
                "phase",
                format!("{:?}", want.phase),
                format!("{:?}", outcome.phase.as_deref()),
            );
        }
        differ(
            "block",
            format!("{:?}", want.block),
            format!("{:?}", outcome.block.as_deref()),
        );
        differ(
            "within limits",
            format!("{:?}", want.within_limits),
            format!("{:?}", outcome.within_limits),
        );
        differ(
            "counts",
            format!("{:?}", want.counts),
            format!("{:?}", outcome.counts),
        );
    }
    Some(problems)
}

/// Whether the formulas cover this condition.
#[cfg(test)]
pub(super) fn applies(spec: &Spec) -> bool {
    expected(spec).is_some()
}
