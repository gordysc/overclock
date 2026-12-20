-- Every key starts with the workspace, so that no lookup can cross workspaces.
-- Times are integer nanoseconds. A column with `utc` is UTC and the others are monotonic.

CREATE TABLE capture (
    workspace_id TEXT NOT NULL,
    capture_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('recording', 'ready', 'partial', 'failed')),
    preset TEXT NOT NULL,
    duration_limit_ns INTEGER NOT NULL,
    requested_utc_ns INTEGER NOT NULL,
    finished_utc_ns INTEGER,
    engine_version TEXT NOT NULL,
    worker_major INTEGER NOT NULL,
    worker_minor INTEGER NOT NULL,
    -- The committed manifest. A recording has none, and a failed capture can have none.
    revision INTEGER,
    manifest_sha256 BLOB CHECK (length(manifest_sha256) = 32),
    PRIMARY KEY (workspace_id, capture_id),
    CHECK ((revision IS NULL) = (manifest_sha256 IS NULL)),
    CHECK (state != 'recording' OR (finished_utc_ns IS NULL AND revision IS NULL)),
    CHECK (state NOT IN ('ready', 'partial') OR revision IS NOT NULL)
) STRICT, WITHOUT ROWID;

CREATE INDEX capture_by_time ON capture (workspace_id, requested_utc_ns);

-- One recorded process of a capture.
CREATE TABLE member (
    workspace_id TEXT NOT NULL,
    capture_id TEXT NOT NULL,
    member_index INTEGER NOT NULL,
    target_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    runtime_version TEXT NOT NULL,
    -- The clocks when the worker attached.
    bound_monotonic_ns INTEGER NOT NULL,
    bound_utc_ns INTEGER NOT NULL,
    bound_uncertainty_ns INTEGER NOT NULL,
    -- The half-open range of the usable samples. Absent without samples.
    start_ns INTEGER,
    end_ns INTEGER,
    PRIMARY KEY (workspace_id, capture_id, member_index),
    FOREIGN KEY (workspace_id, capture_id) REFERENCES capture,
    CHECK ((start_ns IS NULL) = (end_ns IS NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX member_by_target ON member (workspace_id, target_id, generation, start_ns);

-- One block file of a member.
CREATE TABLE block (
    workspace_id TEXT NOT NULL,
    capture_id TEXT NOT NULL,
    member_index INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    kind TEXT NOT NULL,
    -- Absent for a block without a time, such as a dictionary.
    start_ns INTEGER,
    end_ns INTEGER,
    samples INTEGER NOT NULL,
    byte_length INTEGER NOT NULL,
    sha256 BLOB NOT NULL CHECK (length(sha256) = 32),
    PRIMARY KEY (workspace_id, capture_id, member_index, sequence),
    FOREIGN KEY (workspace_id, capture_id, member_index) REFERENCES member,
    CHECK ((start_ns IS NULL) = (end_ns IS NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX block_by_time ON block (workspace_id, capture_id, member_index, kind, start_ns);
