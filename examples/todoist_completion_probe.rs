//! Temporary Phase 3D-2V probe. The application CLI has its own command set.

#[cfg(any(windows, target_os = "macos"))]
use {
    assignment_manager::todoist::{CompletionProbe, TodoistClient},
    std::io::{self, IsTerminal},
    zeroize::Zeroizing,
};

const USAGE: &str = "Temporary Todoist observation probe. Run only after live-read approval.\n\
Usage:\n  todoist_completion_probe --approved-account-id\n\
  todoist_completion_probe --approved-project-check ACCOUNT_ID PROJECT_ID\n\
  todoist_completion_probe --approved-read ACCOUNT_ID PROJECT_ID TASK_ID_OR_DASH SINCE UNTIL [LIMIT]\n\
Use RFC3339 timestamps, limit 1-50 (default 50), and '-' before a test task exists.\n\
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
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn run(args: &[&str]) -> Result<(), String> {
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
        _ => return Err("Invalid arguments. Use --help.".into()),
    }
    Ok(())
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
