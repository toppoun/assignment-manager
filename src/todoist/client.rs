use std::{
    collections::HashSet,
    error::Error,
    fmt,
    io::{self, Read},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use chrono::{DateTime, Datelike, Months, SecondsFormat, Utc};
use reqwest::{
    Method, StatusCode, Url,
    blocking::{Client, RequestBuilder, Response},
    header::{AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER},
};
use serde::{Deserialize, de::DeserializeOwned};
use zeroize::Zeroizing;

use crate::request_gate::{GateSlot, GateStop, RateLimit, RateLimitRecord, RequestGate};

use super::model::{
    Account, CompletedTask, CompletedTaskHistory, Project, Task, TaskDetail, valid_id,
};

mod probe;
mod write_probe;
pub use probe::CompletionProbe;
pub use write_probe::CompletionWriteProbe;

const ORIGIN: &str = "https://api.todoist.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const READ_BUDGET: Duration = Duration::from_secs(30);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
const READ_ATTEMPTS: u32 = 3;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LIST_PAGES: usize = 50;
const MAX_LIST_TASKS: usize = 10_000;
const PAGE_SIZE: u16 = 200;
const COMPLETED_PAGE_SIZE: usize = 50;

#[derive(Deserialize)]
struct ActivePage {
    results: Vec<Task>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct CompletedPage {
    items: Vec<CompletedTask>,
    next_cursor: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
pub(crate) struct Section {
    id: String,
    user_id: String,
    project_id: String,
    updated_at: Option<DateTime<Utc>>,
    is_archived: bool,
    is_deleted: bool,
}

/// A sanitized error. No remote messages, response bodies, or credentials are retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum TodoistError {
    Configuration,
    InvalidInput,
    Unauthorized,
    Forbidden,
    NotFound,
    RateLimited,
    Http(u16),
    Timeout,
    Transport,
    ResponseTooLarge,
    InvalidResponse,
    UnexpectedResource,
    IncompleteList,
    /// A bounded read-only operation refused to send the request.
    BudgetExhausted,
}

impl fmt::Display for TodoistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Todoist API: {self:?}")
    }
}

impl Error for TodoistError {}

pub struct TodoistClient {
    http: Client,
    origin: Url,
    request_timeout: Duration,
    requests: AtomicUsize,
    gate: GateSlot,
    limited: RateLimitRecord,
}

#[derive(Debug)]
pub(super) struct Failure {
    pub error: TodoistError,
    pub retry_after: Option<Duration>,
}

impl From<TodoistError> for Failure {
    fn from(error: TodoistError) -> Self {
        Self {
            error,
            retry_after: None,
        }
    }
}

impl TodoistClient {
    pub fn new(token: &str) -> Result<Self, TodoistError> {
        let origin = Url::parse(ORIGIN).map_err(|_| TodoistError::Configuration)?;
        Self::build(origin, token, true, REQUEST_TIMEOUT)
    }

    #[cfg(any(test, feature = "synthetic-https-fixture"))]
    #[doc(hidden)]
    pub fn for_mock(
        address: std::net::SocketAddr,
        token: &str,
        timeout: Duration,
    ) -> Result<Self, TodoistError> {
        if !address.ip().is_loopback() {
            return Err(TodoistError::Configuration);
        }
        let origin =
            Url::parse(&format!("http://{address}")).map_err(|_| TodoistError::Configuration)?;
        Self::build(origin, token, false, timeout)
    }

    fn build(
        origin: Url,
        token: &str,
        https_only: bool,
        request_timeout: Duration,
    ) -> Result<Self, TodoistError> {
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(TodoistError::Configuration);
        }
        let bearer = Zeroizing::new(format!("Bearer {token}"));
        let mut header = HeaderValue::from_str(&bearer).map_err(|_| TodoistError::Configuration)?;
        header.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, header);
        let http = Client::builder()
            .https_only(https_only)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .tls_sslkeylogfile(false)
            .connect_timeout(CONNECT_TIMEOUT.min(request_timeout))
            .timeout(request_timeout)
            .default_headers(headers)
            .build()
            .map_err(|_| TodoistError::Configuration)?;
        Ok(Self {
            http,
            origin,
            request_timeout,
            requests: AtomicUsize::new(0),
            gate: GateSlot::default(),
            limited: RateLimitRecord::default(),
        })
    }

    pub(crate) fn gate(&self) -> &GateSlot {
        &self.gate
    }

    /// The rate limits of this client that no retry or later confirmation got
    /// past.
    pub fn rate_limit_record(&self) -> RateLimitRecord {
        self.limited.clone()
    }

    /// Record a request that is given up. Other errors are ignored.
    pub(super) fn note_limit(&self, error: TodoistError, retry_after: Option<Duration>) {
        if error == TodoistError::RateLimited {
            self.limited.note(RateLimit {
                retry_after,
                blocked: false,
            });
        }
    }

    pub fn account(&self) -> Result<Account, TodoistError> {
        #[derive(Deserialize)]
        struct AccountResponse {
            user: Account,
        }
        let response: AccountResponse = self.read(Instant::now() + READ_BUDGET, || {
            self.sync_request()
                .form(&[("sync_token", "*"), ("resource_types", r#"["user"]"#)])
        })?;
        if !valid_id(&response.user.id) {
            return Err(TodoistError::InvalidResponse);
        }
        Ok(response.user)
    }

    /// Retrieve project metadata by ID. A successful lookup can return an inactive
    /// or shared project. Check its metadata before using it as a sync target.
    pub fn project(&self, project_id: &str) -> Result<Project, TodoistError> {
        check_id(project_id)?;
        let project: Project = self.read(Instant::now() + READ_BUDGET, || {
            self.request(Method::GET, &["projects", project_id], &[])
        })?;
        if project.id != project_id {
            return Err(TodoistError::UnexpectedResource);
        }
        if project
            .workspace_id
            .as_deref()
            .is_some_and(|id| !valid_id(id))
        {
            return Err(TodoistError::InvalidResponse);
        }
        Ok(project)
    }

    /// Look up an active task and verify its project. NotFound does not establish
    /// why a task is no longer visible at this endpoint.
    pub fn active_task(&self, project_id: &str, task_id: &str) -> Result<Task, TodoistError> {
        check_id(project_id)?;
        check_id(task_id)?;
        let task: Task = self.read(Instant::now() + READ_BUDGET, || {
            self.request(Method::GET, &["tasks", task_id], &[])
        })?;
        if task.id != task_id {
            return Err(TodoistError::UnexpectedResource);
        }
        validate_task(&task, project_id)?;
        Ok(task)
    }

    /// Read an individual task for completion observation. The caller must
    /// first verify the account and project and select an owned task ID.
    /// A response for another project is returned without the task payload.
    pub fn task_detail(&self, project_id: &str, task_id: &str) -> Result<TaskDetail, TodoistError> {
        self.task_detail_with_state(project_id, task_id)
            .map(|(detail, _)| detail)
    }

    /// `task_detail`, plus whether the returned task is open. For a task of
    /// another project this flag is all that is kept of it.
    pub(crate) fn task_detail_with_state(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> Result<(TaskDetail, bool), TodoistError> {
        check_id(project_id)?;
        check_id(task_id)?;
        let (status, body) = self.retry_read(
            Instant::now() + READ_BUDGET,
            || self.request(Method::GET, &["tasks", task_id], &[]),
            |request| self.send_body(request),
        )?;
        if status != 200 {
            return Err(TodoistError::Http(status));
        }
        let task: Task =
            serde_json::from_slice(&body).map_err(|_| TodoistError::InvalidResponse)?;
        if task.id != task_id {
            return Err(TodoistError::UnexpectedResource);
        }
        validate_task_fields(&task)?;
        let account_id = task.user_id.clone();
        let open = !task.checked && !task.is_deleted && task.completed_at.is_none();
        let detail = TaskDetail {
            account_id,
            project_id: project_id.into(),
            task_id: task_id.into(),
            task: (task.project_id == project_id).then_some(task),
        };
        Ok((detail, open))
    }

    pub(crate) fn active_section(
        &self,
        project_id: &str,
        account_id: &str,
        section_id: &str,
    ) -> Result<Section, TodoistError> {
        check_id(project_id)?;
        check_id(account_id)?;
        check_id(section_id)?;
        let section: Section = self.read(Instant::now() + READ_BUDGET, || {
            self.request(Method::GET, &["sections", section_id], &[])
        })?;
        if section.id != section_id
            || section.project_id != project_id
            || section.user_id != account_id
            || section.is_archived
            || section.is_deleted
        {
            return Err(TodoistError::UnexpectedResource);
        }
        Ok(section)
    }

    /// Return a complete project-scoped list, including when it is empty.
    pub fn active_tasks(&self, project_id: &str) -> Result<Vec<Task>, TodoistError> {
        self.read_active_tasks(project_id, MAX_LIST_PAGES, MAX_LIST_TASKS)
    }

    pub(super) fn read_active_tasks(
        &self,
        project_id: &str,
        max_pages: usize,
        max_tasks: usize,
    ) -> Result<Vec<Task>, TodoistError> {
        check_id(project_id)?;
        let deadline = Instant::now() + READ_BUDGET;
        let mut cursor = None::<String>;
        let mut tasks = Vec::new();
        let mut seen_cursors = HashSet::new();
        let mut seen_ids = HashSet::new();
        let page_size = PAGE_SIZE.to_string();
        for _ in 0..max_pages {
            // A gated operation is bounded by its own deadline, and its spacing
            // must not use up the budget shared by the pages.
            let deadline = if self.gate.get().is_some() {
                Instant::now() + READ_BUDGET
            } else {
                deadline
            };
            let page: ActivePage = self.read(deadline, || {
                let mut query = vec![("project_id", project_id), ("limit", page_size.as_str())];
                if let Some(cursor) = &cursor {
                    query.push(("cursor", cursor));
                }
                self.request(Method::GET, &["tasks"], &query)
            })?;
            if page.results.len() > usize::from(PAGE_SIZE)
                || tasks.len() + page.results.len() > max_tasks
            {
                return Err(TodoistError::IncompleteList);
            }
            for task in page.results {
                validate_task(&task, project_id)?;
                if !seen_ids.insert(task.id.clone()) {
                    return Err(TodoistError::IncompleteList);
                }
                tasks.push(task);
            }
            let Some(next) = page.next_cursor else {
                return Ok(tasks);
            };
            cursor = Some(check_next_cursor(next, &mut seen_cursors)?);
        }
        Err(TodoistError::IncompleteList)
    }

    /// Read completion history for one project in the UTC interval `[since, until)`.
    /// Use nonempty windows of at most three UTC calendar months. A successful
    /// result includes every validated page through a null or omitted terminal cursor.
    /// The records provide historical evidence. The task's current state requires
    /// separate observation.
    pub fn completed_tasks(
        &self,
        project_id: &str,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<CompletedTaskHistory, TodoistError> {
        self.read_completed_tasks(project_id, since, until, MAX_LIST_PAGES, MAX_LIST_TASKS)
    }

    pub(super) fn read_completed_tasks(
        &self,
        project_id: &str,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
        max_pages: usize,
        max_tasks: usize,
    ) -> Result<CompletedTaskHistory, TodoistError> {
        check_id(project_id)?;
        if !valid_completion_window(since, until) {
            return Err(TodoistError::InvalidInput);
        }

        let deadline = Instant::now() + READ_BUDGET;
        let from = since.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let to = until.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let page_size = COMPLETED_PAGE_SIZE.to_string();
        let mut cursor = None::<String>;
        let mut seen_cursors = HashSet::new();
        let mut records = Vec::new();
        for _ in 0..max_pages {
            let page: CompletedPage = self.read(deadline, || {
                let mut query = vec![
                    ("project_id", project_id),
                    ("since", from.as_str()),
                    ("until", to.as_str()),
                    ("limit", page_size.as_str()),
                ];
                if let Some(cursor) = &cursor {
                    query.push(("cursor", cursor));
                }
                self.request(
                    Method::GET,
                    &["tasks", "completed", "by_completion_date"],
                    &query,
                )
            })?;
            if page.items.len() > COMPLETED_PAGE_SIZE
                || records.len() + page.items.len() > max_tasks
            {
                return Err(TodoistError::IncompleteList);
            }
            for record in &page.items {
                record.validate(project_id, since, until)?;
            }
            records.extend(page.items);
            let Some(next) = page.next_cursor else {
                return Ok(CompletedTaskHistory::new(project_id, since, until, records));
            };
            cursor = Some(check_next_cursor(next, &mut seen_cursors)?);
        }
        Err(TodoistError::IncompleteList)
    }

    pub(super) fn sync_request(&self) -> RequestBuilder {
        self.request(Method::POST, &["sync"], &[])
    }

    fn request(&self, method: Method, segments: &[&str], query: &[(&str, &str)]) -> RequestBuilder {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("Todoist origin is hierarchical")
            .clear()
            .extend(["api", "v1"])
            .extend(segments.iter().copied());
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        self.http.request(method, url)
    }

    fn read<T: DeserializeOwned>(
        &self,
        deadline: Instant,
        make_request: impl Fn() -> RequestBuilder,
    ) -> Result<T, TodoistError> {
        self.retry_read(deadline, make_request, |request| self.send_once(request))
    }

    fn retry_read<T>(
        &self,
        deadline: Instant,
        make_request: impl Fn() -> RequestBuilder,
        send: impl Fn(RequestBuilder) -> Result<T, Failure>,
    ) -> Result<T, TodoistError> {
        let gate = self.gate.get();
        let mut deadline = deadline;
        // The last answered failure: a refused retry must not hide that the
        // request was already sent.
        let mut sent = None;
        for attempt in 0..READ_ATTEMPTS {
            if let Some(gate) = &gate {
                match gate.pace() {
                    Ok(waited) => deadline += waited,
                    Err(_) => return Err(sent.unwrap_or(TodoistError::BudgetExhausted)),
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TodoistError::Timeout);
            }
            let request = make_request().timeout(self.request_timeout.min(remaining));
            match send(request) {
                Ok(response) => return Ok(response),
                Err(failure) => {
                    if failure.error == TodoistError::BudgetExhausted {
                        return Err(sent.unwrap_or(failure.error));
                    }
                    sent = Some(failure.error);
                    let give_up = || {
                        self.note_limit(failure.error, failure.retry_after);
                        if let Some(gate) = &gate
                            && failure.error == TodoistError::RateLimited
                        {
                            gate.stop_with(GateStop::RateLimited);
                        }
                        Err(failure.error)
                    };
                    if attempt + 1 == READ_ATTEMPTS || !retryable(failure.error) {
                        return give_up();
                    }
                    let backoff = Duration::from_millis(50 * 2u64.pow(attempt));
                    let delay = backoff.max(failure.retry_after.unwrap_or_default());
                    if delay > MAX_RETRY_DELAY
                        || delay >= deadline.saturating_duration_since(Instant::now())
                        || gate.as_ref().is_some_and(|gate| delay >= gate.remaining())
                    {
                        return give_up();
                    }
                    thread::sleep(delay);
                }
            }
        }
        unreachable!("the final attempt always returns")
    }

    pub(super) fn send_once<T: DeserializeOwned>(
        &self,
        builder: RequestBuilder,
    ) -> Result<T, Failure> {
        let (_, body) = self.send_body(builder)?;
        serde_json::from_slice(&body).map_err(|_| TodoistError::InvalidResponse.into())
    }

    pub(super) fn send_body(&self, builder: RequestBuilder) -> Result<(u16, Vec<u8>), Failure> {
        let mut request = builder.build().map_err(|_| TodoistError::InvalidInput)?;
        if request.body().is_some_and(|body| {
            body.as_bytes()
                .is_none_or(|bytes| bytes.len() > MAX_REQUEST_BYTES)
        }) {
            return Err(TodoistError::InvalidInput.into());
        }
        let gate: Option<std::sync::Arc<RequestGate>> = self.gate.get();
        if let Some(gate) = &gate {
            let remaining = gate.admit().map_err(|_| TodoistError::BudgetExhausted)?;
            let timeout = request.timeout().copied().unwrap_or(self.request_timeout);
            *request.timeout_mut() = Some(timeout.min(remaining));
        }
        self.requests.fetch_add(1, Ordering::Relaxed);
        let response = self.http.execute(request).map_err(|error| {
            if error.is_timeout() {
                TodoistError::Timeout
            } else {
                TodoistError::Transport
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            let header_delay = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| parse_retry_after(value.to_str().ok()?));
            let body_delay = if retryable(status_error(status)) {
                read_body(response).ok().and_then(|body| {
                    let error: ErrorResponse = serde_json::from_slice(&body).ok()?;
                    Some(Duration::from_secs(error.error_extra?.retry_after?))
                })
            } else {
                None
            };
            return Err(Failure {
                error: status_error(status),
                retry_after: header_delay.max(body_delay),
            });
        }
        Ok((status.as_u16(), read_body(response)?))
    }
}

fn valid_completion_window(since: DateTime<Utc>, until: DateTime<Utc>) -> bool {
    since < until
        && (1..=9999).contains(&since.year())
        && (1..=9999).contains(&until.year())
        && since
            .checked_add_months(Months::new(3))
            .is_some_and(|latest| until <= latest)
}

#[derive(Deserialize)]
struct ErrorResponse {
    error_extra: Option<Backoff>,
}

#[derive(Deserialize)]
struct Backoff {
    retry_after: Option<u64>,
}

fn parse_retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse() {
        return Some(Duration::from_secs(seconds));
    }
    let until = DateTime::parse_from_rfc2822(value).ok()?;
    Some((until.to_utc() - Utc::now()).to_std().unwrap_or_default())
}

fn read_body(response: Response) -> Result<Vec<u8>, TodoistError> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES)
    {
        return Err(TodoistError::ResponseTooLarge);
    }
    let mut body = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut
                || error
                    .get_ref()
                    .and_then(|cause| cause.downcast_ref::<reqwest::Error>())
                    .is_some_and(reqwest::Error::is_timeout)
            {
                TodoistError::Timeout
            } else {
                TodoistError::Transport
            }
        })?;
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(TodoistError::ResponseTooLarge);
    }
    Ok(body)
}

fn status_error(status: StatusCode) -> TodoistError {
    match status {
        StatusCode::UNAUTHORIZED => TodoistError::Unauthorized,
        StatusCode::FORBIDDEN => TodoistError::Forbidden,
        StatusCode::NOT_FOUND => TodoistError::NotFound,
        StatusCode::TOO_MANY_REQUESTS => TodoistError::RateLimited,
        _ => TodoistError::Http(status.as_u16()),
    }
}

fn retryable(error: TodoistError) -> bool {
    matches!(
        error,
        TodoistError::RateLimited
            | TodoistError::Timeout
            | TodoistError::Transport
            | TodoistError::Http(500 | 502 | 503 | 504)
    )
}

pub(super) fn check_id(id: &str) -> Result<(), TodoistError> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(TodoistError::InvalidInput)
    }
}

fn check_next_cursor(next: String, seen: &mut HashSet<String>) -> Result<String, TodoistError> {
    if next.is_empty()
        || next.len() > 4096
        || !next.bytes().all(|byte| byte.is_ascii_graphic())
        || !seen.insert(next.clone())
    {
        return Err(TodoistError::IncompleteList);
    }
    Ok(next)
}

fn validate_task(task: &Task, project_id: &str) -> Result<(), TodoistError> {
    if task.project_id != project_id {
        return Err(TodoistError::UnexpectedResource);
    }
    validate_task_fields(task)
}

fn validate_task_fields(task: &Task) -> Result<(), TodoistError> {
    if !valid_id(&task.id)
        || !valid_id(&task.project_id)
        || !valid_id(&task.user_id)
        || task.parent_id.as_deref().is_some_and(|id| !valid_id(id))
        || task.section_id.as_deref().is_some_and(|id| !valid_id(id))
        || !(1..=4).contains(&task.priority)
    {
        return Err(TodoistError::InvalidResponse);
    }
    Ok(())
}
