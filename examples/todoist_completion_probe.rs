//! Standalone Todoist completion diagnostics. The application CLI has its own command set.

#[cfg(any(windows, target_os = "macos"))]
use {
    assignment_manager::todoist::{CompletionProbe, CompletionWriteProbe, TodoistClient},
    std::io::{self, IsTerminal},
    zeroize::Zeroizing,
};

const USAGE: &str = "Standalone Todoist completion probe. Use only on approved test fixtures.\n\
Usage:\n  todoist_completion_probe --approved-account-id\n\
  todoist_completion_probe --approved-project-check ACCOUNT_ID PROJECT_ID\n\
  todoist_completion_probe --approved-read ACCOUNT_ID PROJECT_ID TASK_ID_OR_DASH SINCE UNTIL [LIMIT]\n\
  todoist_completion_probe --approved-complete ACCOUNT_ID PROJECT_ID TASK_ID SINCE UNTIL [--completed-descendant ID ...]\n\
  todoist_completion_probe --approved-complete-propagation ACCOUNT_ID PROJECT_ID TASK_ID SINCE UNTIL --open-descendant ID [--open-descendant ID ...] [--completed-descendant ID ...]\n\
Use RFC3339 timestamps, limit 1-50 (default 50), and '-' before a test task exists.\n\
Writing requires fresh AM3E3- fixtures in AssignmentManager Test and exact interactive confirmation.\n\
Declare all descendants and use a history window covering their completions and the run.\n\
The tool prompts for the token on the terminal.";

#[cfg(any(windows, target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let args: Option<Vec<_>> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().ok())
        .collect();
    let Some(args) = args else {
        eprintln!("Invalid arguments.");
        return std::process::ExitCode::from(2);
    };
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn run(args: &[&str]) -> Result<u8, String> {
    match args {
        [] | ["--help"] => println!("{USAGE}"),
        ["--approved-account-id"] => {
            let client = prompt_client()?;
            let account = client.account().map_err(|error| error.to_string())?;
            println!("{}", serde_json::json!({"account_id": account.id}));
        }
        ["--approved-project-check", account_id, project_id] => {
            let client = prompt_client()?;
            let account = client.account().map_err(|error| error.to_string())?;
            if account.id != *account_id {
                return Err("Todoist account does not match the approved account ID.".into());
            }
            let project = client
                .project(project_id)
                .map_err(|error| error.to_string())?;
            println!(
                "{}",
                serde_json::json!({
                    "account_id": account.id,
                    "project_id": project.id,
                    "visibility": project.visibility,
                    "eligible": project.is_active_private_project(),
                    "is_shared": project.is_shared,
                    "is_archived": project.is_archived,
                    "is_deleted": project.is_deleted,
                    "is_frozen": project.is_frozen,
                    "has_workspace": project.workspace_id.is_some(),
                    "inbox_project": project.inbox_project,
                })
            );
        }
        [
            "--approved-read",
            account,
            project,
            task,
            since,
            until,
            rest @ ..,
        ] => {
            let limit = match rest {
                [] => 50,
                [limit] => limit.parse().map_err(|_| "Invalid limit.")?,
                _ => return Err("Invalid arguments. Use --help.".into()),
            };
            let probe = CompletionProbe::new(
                account,
                project,
                (*task != "-").then_some(*task),
                since.parse().map_err(|_| "Invalid since timestamp.")?,
                until.parse().map_err(|_| "Invalid until timestamp.")?,
                limit,
            )
            .map_err(|error| error.to_string())?;
            let client = prompt_client()?;
            let report = probe.observe(&client).map_err(|error| error.to_string())?;
            println!("{report}");
        }
        [
            mode @ ("--approved-complete" | "--approved-complete-propagation"),
            account,
            project,
            task,
            since,
            until,
            rest @ ..,
        ] => {
            let propagation = *mode == "--approved-complete-propagation";
            let mut open = Vec::new();
            let mut completed = Vec::new();
            let mut pairs = rest.chunks_exact(2);
            for pair in &mut pairs {
                match pair {
                    ["--open-descendant", id] if propagation => open.push(*id),
                    ["--completed-descendant", id] => completed.push(*id),
                    _ => return Err("Invalid descendant arguments. Use --help.".into()),
                }
            }
            if !pairs.remainder().is_empty() || (propagation && open.is_empty()) {
                return Err("Declare the descendant IDs required by this mode. Use --help.".into());
            }
            let since = since.parse().map_err(|_| "Invalid since timestamp.")?;
            let until = until.parse().map_err(|_| "Invalid until timestamp.")?;
            let probe =
                CompletionWriteProbe::new(account, project, task, since..until, &open, &completed)
                    .map_err(|error| error.to_string())?;
            let client = prompt_client()?;
            let verb = if propagation { "PROPAGATE" } else { "COMPLETE" };
            let expected = format!("{verb} {task}");
            let report = probe.run(&client, |preview| {
                eprintln!("{preview}");
                eprintln!("Verify the fresh test task and every descendant in the Todoist UI. Stop other edits to the project.");
                eprintln!("Type {expected} to send one item_complete after rechecking, or press Enter to cancel.");
                let mut input = String::new();
                io::stdin().read_line(&mut input).is_ok()
                    && input.trim_end_matches(['\r', '\n']) == expected
            });
            println!("{report}");
            return Ok(match report["status"].as_str() {
                Some("confirmed") => 0,
                Some("rejected") => 3,
                Some("outcome_unknown") => 4,
                Some("readback_failed" | "unexpected_change") => 5,
                _ => 2,
            });
        }
        _ => return Err("Invalid arguments. Use --help.".into()),
    }
    Ok(0)
}

#[cfg(any(windows, target_os = "macos"))]
fn prompt_client() -> Result<TodoistClient, String> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("An interactive terminal is required for the hidden token prompt.".into());
    }
    let token = Zeroizing::new(
        rpassword::prompt_password("Todoist test account token (hidden): ")
            .map_err(|_| "Could not read the hidden token.")?,
    );
    TodoistClient::new(&token).map_err(|error| error.to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> std::process::ExitCode {
    eprintln!("{USAGE}\nThe hidden token prompt is available on Windows and macOS.");
    std::process::ExitCode::from(2)
}
