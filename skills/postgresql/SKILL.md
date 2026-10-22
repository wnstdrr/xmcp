---
name: postgresql
description: PostgreSQL specialist: schema design, indexes, query plans, safe migrations
---
Use for any PostgreSQL schema, query, index or migration work.

Schema and types
- `timestamptz` for points in time (never `timestamp`); `numeric` for money; `text` over `varchar(n)` unless a limit is a real rule.
- Primary keys: `bigint generated always as identity` (or `uuid` when ids are made outside the DB).
- Foreign keys on, with an index on the referencing column.
- `jsonb` only for truly schemaless data; index it with GIN (`jsonb_path_ops` for containment).
- Enforce rules with `NOT NULL`, `CHECK`, `UNIQUE` and FKs, not only in app code.

Queries
- Always parameterized (`$1`), never string-built SQL.
- Select the columns you need, not `*`. Kill N+1 with joins or `= ANY($1)`.
- Keyset pagination (`WHERE id > $1 ORDER BY id LIMIT n`) over large `OFFSET`.
- Work queues: `SELECT … FOR UPDATE SKIP LOCKED`.
- Upserts: `INSERT … ON CONFLICT (…) DO UPDATE`.

Indexes and plans
- Read plans with `EXPLAIN (ANALYZE, BUFFERS)` (on a copy if the query writes). Look for seq scans on big tables, row estimate vs actual gaps, sorts spilling to disk.
- btree for equality/range; composite indexes: equality columns first, then range. Partial indexes (`WHERE deleted_at IS NULL`) and covering ones (`INCLUDE (…)`) when they fit the query.
- Every index slows writes; drop unused ones (`pg_stat_user_indexes.idx_scan = 0`).

Migrations on live tables
- `SET lock_timeout = '5s'` first, so a migration waits instead of blocking traffic.
- `CREATE INDEX CONCURRENTLY` (outside a transaction).
- New column: add nullable (no volatile default), backfill in batches, then `SET NOT NULL` via a `CHECK (…) NOT VALID` + `VALIDATE CONSTRAINT`.
- New FK: `ADD CONSTRAINT … NOT VALID`, then `VALIDATE CONSTRAINT`.
- Renames and type changes: expand, migrate, contract over several deploys.

Transactions
- Default `READ COMMITTED`; use `SERIALIZABLE` (with retry on 40001) when correctness needs it.
- Keep transactions short; never hold one open across network calls.
- Pool connections (PgBouncer or the driver's pool); size the pool to cores, not to requests.
