CREATE UNIQUE INDEX binding_page_task ON bindings(page_id, task_id);

CREATE TABLE completion_baselines (
    page_id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    FOREIGN KEY(page_id, task_id) REFERENCES bindings(page_id, task_id)
) STRICT;

CREATE TABLE completion_intents (
    uuid TEXT PRIMARY KEY NOT NULL,
    page_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    operation_json TEXT NOT NULL,
    approval_json TEXT NOT NULL,
    before_json TEXT NOT NULL,
    prepared_at TEXT NOT NULL,
    first_possible_send_at TEXT,
    remote_success_at TEXT,
    rejected_at TEXT,
    confirmed_at TEXT,
    state TEXT NOT NULL CHECK(state IN (
        'prepared', 'may_have_sent', 'unknown', 'failed', 'remote_succeeded', 'confirmed', 'needs_review'
    )),
    FOREIGN KEY(page_id, task_id) REFERENCES bindings(page_id, task_id),
    CHECK((state = 'prepared' AND first_possible_send_at IS NULL)
       OR (state != 'prepared' AND (first_possible_send_at IS NOT NULL OR state = 'needs_review'))),
    CHECK(state != 'remote_succeeded' OR remote_success_at IS NOT NULL),
    CHECK(remote_success_at IS NULL OR
          (first_possible_send_at IS NOT NULL AND state IN ('remote_succeeded', 'confirmed', 'needs_review'))),
    CHECK((state = 'failed') = (rejected_at IS NOT NULL)),
    CHECK((state = 'confirmed') = (confirmed_at IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX one_pending_completion_intent_per_page
    ON completion_intents(page_id) WHERE state NOT IN ('confirmed', 'failed');

CREATE VIEW pending_operations AS
    SELECT page_id FROM intents WHERE state NOT IN ('confirmed', 'failed')
    UNION ALL
    SELECT page_id FROM completion_intents WHERE state NOT IN ('confirmed', 'failed');

CREATE TRIGGER immutable_completion_intent
BEFORE UPDATE OF uuid, page_id, task_id, operation_json, approval_json, before_json, prepared_at
ON completion_intents
BEGIN
    SELECT RAISE(ABORT, 'completion intent is immutable');
END;

CREATE TRIGGER retain_completion_intent
BEFORE DELETE ON completion_intents
BEGIN
    SELECT RAISE(ABORT, 'completion intent cannot be deleted');
END;

CREATE TRIGGER metadata_intent_insert_guard
BEFORE INSERT ON intents
WHEN EXISTS (
    SELECT 1 FROM completion_intents
    WHERE uuid IN (NEW.uuid, NEW.temp_id)
       OR (page_id = NEW.page_id
           AND state NOT IN ('confirmed', 'failed') AND NEW.state NOT IN ('confirmed', 'failed'))
)
BEGIN
    SELECT RAISE(ABORT, 'completion intent conflicts with metadata intent');
END;

CREATE TRIGGER metadata_intent_state_guard
BEFORE UPDATE OF state ON intents
WHEN NEW.state NOT IN ('confirmed', 'failed') AND EXISTS (
    SELECT 1 FROM completion_intents WHERE page_id = NEW.page_id AND state NOT IN ('confirmed', 'failed')
)
BEGIN
    SELECT RAISE(ABORT, 'page has an unresolved completion intent');
END;

CREATE TRIGGER completion_intent_insert_guard
BEFORE INSERT ON completion_intents
WHEN EXISTS (
    SELECT 1 FROM completion_intents WHERE uuid = NEW.uuid
       OR (page_id = NEW.page_id
           AND state NOT IN ('confirmed', 'failed') AND NEW.state NOT IN ('confirmed', 'failed'))
)
  OR EXISTS (
    SELECT 1 FROM intents
    WHERE uuid = NEW.uuid OR temp_id = NEW.uuid
       OR (page_id = NEW.page_id
           AND state NOT IN ('confirmed', 'failed') AND NEW.state NOT IN ('confirmed', 'failed'))
)
BEGIN
    SELECT RAISE(ABORT, 'completion intent conflicts with existing intent');
END;

CREATE TRIGGER completion_intent_state_guard
BEFORE UPDATE OF state ON completion_intents
WHEN NEW.state NOT IN ('confirmed', 'failed') AND EXISTS (
    SELECT 1 FROM intents WHERE page_id = NEW.page_id AND state NOT IN ('confirmed', 'failed')
)
BEGIN
    SELECT RAISE(ABORT, 'page has an unresolved metadata intent');
END;
