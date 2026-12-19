-- The coordination state of development workflows. No credentials, ticket bodies,
-- transcripts, note content or complete logs.

CREATE TABLE workflows (
    workflow_id     TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL,
    repository      TEXT NOT NULL,
    phase           TEXT NOT NULL,
    version         INTEGER NOT NULL,
    binding_digest  TEXT,
    evidence_digest TEXT,
    policy_digest   TEXT NOT NULL,
    attempts_used   INTEGER NOT NULL CHECK (attempts_used >= 0),
    rounds_used     INTEGER NOT NULL CHECK (rounds_used BETWEEN 0 AND 3),
    value           TEXT NOT NULL
) STRICT;

CREATE TRIGGER counters_never_fall BEFORE UPDATE ON workflows
WHEN NEW.attempts_used < OLD.attempts_used OR NEW.rounds_used < OLD.rounds_used
BEGIN SELECT RAISE(ABORT, 'a counter cannot fall'); END;

CREATE TABLE facts (
    workflow_id    TEXT NOT NULL REFERENCES workflows,
    fact_key       TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    outcome        TEXT NOT NULL,
    version        INTEGER NOT NULL,
    at             INTEGER,
    PRIMARY KEY (workflow_id, fact_key)
) STRICT;

CREATE TABLE commands (
    principal       TEXT NOT NULL,
    project_id      TEXT NOT NULL,
    operation       TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    argument_digest TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    PRIMARY KEY (principal, project_id, operation, idempotency_key)
) STRICT;

-- `queue` is the global order of conflicting effects.
CREATE TABLE effects (
    queue       INTEGER PRIMARY KEY AUTOINCREMENT,
    effect_id   TEXT NOT NULL UNIQUE,
    workflow_id TEXT NOT NULL REFERENCES workflows,
    sequence    INTEGER NOT NULL,
    state       TEXT NOT NULL,
    value       TEXT NOT NULL,
    UNIQUE (workflow_id, sequence)
) STRICT;

CREATE TABLE effect_locks (
    scope     TEXT PRIMARY KEY,
    effect_id TEXT NOT NULL REFERENCES effects (effect_id)
) STRICT;

CREATE TABLE ownership (
    runtime_id  TEXT NOT NULL,
    worktree_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL UNIQUE REFERENCES workflows,
    PRIMARY KEY (runtime_id, worktree_id)
) STRICT;

-- The history of a PR outlives its workflows. `pull_request` also names artifact work.
CREATE TABLE pr_reviews (
    repository      TEXT NOT NULL,
    pull_request    TEXT NOT NULL,
    reviewer_floor  INTEGER NOT NULL CHECK (reviewer_floor BETWEEN 0 AND 2),
    active_workflow TEXT REFERENCES workflows,
    value           TEXT NOT NULL,
    PRIMARY KEY (repository, pull_request)
) STRICT;

CREATE TRIGGER floor_never_falls BEFORE UPDATE ON pr_reviews
WHEN NEW.reviewer_floor < OLD.reviewer_floor
BEGIN SELECT RAISE(ABORT, 'the reviewer floor cannot fall'); END;

CREATE TRIGGER one_open_workflow_per_pr BEFORE UPDATE ON pr_reviews
WHEN NEW.active_workflow <> OLD.active_workflow AND EXISTS (
    SELECT 1 FROM workflows
    WHERE workflow_id = OLD.active_workflow AND phase NOT IN ('Completed', 'Cancelled'))
BEGIN SELECT RAISE(ABORT, 'another open workflow has the PR'); END;

CREATE TRIGGER pr_history_stays BEFORE DELETE ON pr_reviews
BEGIN SELECT RAISE(ABORT, 'the history of a PR cannot be deleted'); END;

CREATE TABLE findings (
    finding_id TEXT PRIMARY KEY,
    repository TEXT NOT NULL,
    class      TEXT NOT NULL,
    withdrawn  INTEGER NOT NULL CHECK (withdrawn IN (0, 1)),
    value      TEXT NOT NULL
) STRICT;

CREATE INDEX findings_by_repository ON findings (repository);

CREATE TRIGGER findings_stay BEFORE DELETE ON findings
BEGIN SELECT RAISE(ABORT, 'a source finding cannot be deleted'); END;

-- One row per reviewer request. The digests can repeat, for example when a base moves back.
CREATE TABLE finding_answers (
    finding_id      TEXT NOT NULL REFERENCES findings,
    workflow_id     TEXT NOT NULL REFERENCES workflows,
    round           INTEGER NOT NULL,
    recheck         INTEGER NOT NULL,
    slot            TEXT NOT NULL,
    repository      TEXT NOT NULL,
    pull_request    TEXT NOT NULL,
    head            TEXT NOT NULL,
    binding_digest  TEXT NOT NULL,
    evidence_digest TEXT NOT NULL,
    answer          TEXT NOT NULL,
    PRIMARY KEY (finding_id, workflow_id, round, recheck, slot)
) STRICT;

CREATE TABLE evidence (
    project_id TEXT NOT NULL,
    subject    TEXT NOT NULL,
    check_name TEXT NOT NULL,
    run        INTEGER NOT NULL,
    attempt    INTEGER NOT NULL,
    job        TEXT NOT NULL,
    status     TEXT NOT NULL,
    log        TEXT,
    PRIMARY KEY (project_id, subject, check_name, run, attempt, job)
) STRICT;

CREATE TABLE deliveries (
    workflow_id     TEXT PRIMARY KEY REFERENCES workflows,
    repository      TEXT,
    pull_request    INTEGER,
    artifact_digest TEXT UNIQUE,
    value           TEXT NOT NULL,
    UNIQUE (repository, pull_request),
    CHECK ((pull_request IS NULL) <> (artifact_digest IS NULL))
) STRICT;
