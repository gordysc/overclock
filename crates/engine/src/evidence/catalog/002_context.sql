-- The start of the counters that a capture keeps. Absent in a capture of version 1.
ALTER TABLE member ADD COLUMN context_start_ns INTEGER;

-- One counter value of a context block. The block is the truth, and these rows are its index.
CREATE TABLE metric (
    workspace_id TEXT NOT NULL,
    capture_id TEXT NOT NULL,
    member_index INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    -- The position in the block.
    position INTEGER NOT NULL,
    metric TEXT NOT NULL,
    unit TEXT NOT NULL,
    start_ns INTEGER NOT NULL,
    duration_ns INTEGER NOT NULL,
    validity TEXT NOT NULL CHECK (validity IN ('valid', 'reset', 'unavailable')),
    -- Absent unless the value is valid. A missing value is never a zero.
    value REAL,
    PRIMARY KEY (workspace_id, capture_id, member_index, sequence, position),
    FOREIGN KEY (workspace_id, capture_id, member_index, sequence) REFERENCES block,
    CHECK ((validity = 'valid') = (value IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX metric_by_time ON metric (workspace_id, capture_id, member_index, metric, start_ns);
