CREATE TABLE target (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    notion_data_source_id TEXT NOT NULL,
    todoist_account_id TEXT NOT NULL,
    todoist_project_id TEXT NOT NULL
) STRICT;

CREATE TABLE bindings (
    page_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL UNIQUE,
    linked_at TEXT NOT NULL,
    confirmed_at TEXT,
    managed_content TEXT,
    managed_due TEXT,
    managed_priority INTEGER CHECK(managed_priority BETWEEN 1 AND 4),
    managed_labels TEXT,
    managed_description_line TEXT
) STRICT;

CREATE TABLE intents (
    uuid TEXT PRIMARY KEY NOT NULL,
    page_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('create', 'update')),
    temp_id TEXT UNIQUE,
    target_task_id TEXT,
    operation_json TEXT NOT NULL,
    command_json TEXT NOT NULL,
    prepared_at TEXT NOT NULL,
    first_possible_send_at TEXT,
    remote_task_id TEXT,
    remote_success_at TEXT,
    state TEXT NOT NULL CHECK(state IN (
        'prepared', 'may_have_sent', 'unknown', 'failed', 'remote_succeeded', 'confirmed', 'needs_review'
    )),
    failure_code INTEGER CHECK(failure_code >= 0),
    confirmed_at TEXT,
    CHECK((kind = 'create' AND temp_id IS NOT NULL AND target_task_id IS NULL)
       OR (kind = 'update' AND temp_id IS NULL AND target_task_id IS NOT NULL)),
    CHECK((state = 'prepared' AND first_possible_send_at IS NULL)
       OR (state != 'prepared' AND (first_possible_send_at IS NOT NULL OR state = 'needs_review'))),
    CHECK((state IN ('remote_succeeded', 'confirmed') AND remote_task_id IS NOT NULL)
       OR (state NOT IN ('remote_succeeded', 'confirmed') AND (remote_task_id IS NULL OR state = 'needs_review'))),
    CHECK(remote_task_id IS NULL OR (first_possible_send_at IS NOT NULL AND
          (kind = 'create' OR target_task_id = remote_task_id))),
    CHECK((remote_task_id IS NULL) = (remote_success_at IS NULL)),
    CHECK((state = 'failed') = (failure_code IS NOT NULL)),
    CHECK((state = 'confirmed') = (confirmed_at IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX one_pending_intent_per_page
    ON intents(page_id) WHERE state NOT IN ('confirmed', 'failed');

CREATE TRIGGER immutable_intent
BEFORE UPDATE OF uuid, page_id, kind, temp_id, target_task_id, operation_json, command_json, prepared_at
ON intents
BEGIN
    SELECT RAISE(ABORT, 'operation intent is immutable');
END;
