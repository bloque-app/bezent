-- SPDX-License-Identifier: GPL-3.0-or-later
-- A refused deposit transfer binds no source (INV-2), so someone starting from an arrival could not
-- see that a request naming it was refused. The claimed coordinate is in the request's intake body,
-- which holds addresses the operators must not read. This view gives the operators' role the claimed
-- coordinate, the amount, the named error and the time, and nothing else of the request.
-- Additive: one view and one grant; no change to any table or row.
--
-- The view is owned by the migration owner, so it reads the tables with the owner's rights and its
-- reader needs none. A security barrier: no function of a caller's query is run on a row before the
-- view's own conditions have kept it.
--
-- It starts from the answer, so a request refused before any transfer existed is listed too, with no
-- amount. A deposit request names its arrival as `coordinate`; a conversion request, recorded as a
-- deposit request too, as `conversion_output`. A body is read field by field and never cast unless it
-- has the expected form: one that does not give the whole position gives none of it. The network must
-- be one declared in `networks` and the block hash exactly 32 bytes, which keeps out other text and
-- shorter or longer addresses. It does not keep out every account: `block_hash` is what the requester
-- gave, and a 32-byte account written as hexadecimal looks the same as a block hash, so do not take
-- the column as free of accounts.
CREATE VIEW refused_deposits WITH (security_barrier) AS
SELECT CASE WHEN p.readable THEN p.c ->> 'network' END AS network,
       CASE WHEN p.readable THEN (p.c ->> 'block_number')::bigint END AS block_number,
       CASE WHEN p.readable THEN decode(substr(p.c ->> 'block_hash', 3), 'hex') END AS block_hash,
       CASE WHEN p.readable THEN (p.c -> 'position' ->> 'kind')::position_kind END AS position_kind,
       CASE WHEN p.readable THEN (p.c -> 'position' ->> 'index')::bigint END AS position_index,
       t.amount,
       a.error::text AS error,
       a.answered_at AS refused_at
FROM intake_answers a
JOIN intake i ON i.id = a.intake_id
LEFT JOIN transfers t ON t.id = a.transfer_id
CROSS JOIN LATERAL (
    SELECT q.c,
           COALESCE(
               jsonb_typeof(q.c -> 'network') = 'string'
               AND EXISTS (SELECT 1 FROM networks n WHERE n.network = q.c ->> 'network')
               -- A CASE, so that nothing is cast before its form is known.
               AND CASE WHEN jsonb_typeof(q.c -> 'block_number') = 'number'
                             AND q.c ->> 'block_number' ~ '^[0-9]{1,19}$'
                        THEN (q.c ->> 'block_number')::numeric <= 9223372036854775807
                        ELSE FALSE END
               AND jsonb_typeof(q.c -> 'block_hash') = 'string'
               AND q.c ->> 'block_hash' ~ '^0x[0-9a-fA-F]{64}$'
               AND jsonb_typeof(q.c -> 'position' -> 'kind') = 'string'
               AND q.c -> 'position' ->> 'kind' IN ('transaction', 'log')
               AND CASE WHEN jsonb_typeof(q.c -> 'position' -> 'index') = 'number'
                             AND q.c -> 'position' ->> 'index' ~ '^[0-9]{1,10}$'
                        THEN (q.c -> 'position' ->> 'index')::numeric <= 4294967295
                        ELSE FALSE END,
               FALSE) AS readable
    FROM (SELECT COALESCE(i.body -> 'coordinate', i.body -> 'conversion_output') AS c) q
) p
WHERE i.kind = 'deposit' AND a.error IS NOT NULL;

COMMENT ON VIEW refused_deposits IS
    'One row per refused deposit request: a request naming this arrival was refused. It does not say '
    'that the arrival or a deposit of it was refused: the coordinate is what the requester claimed, '
    'not an observation, several requests may name it, and one may have been accepted later. The '
    'position is empty where the request does not give one whole on a declared network with a block '
    'hash of exactly 32 bytes, the amount where it was refused before any transfer. block_hash is '
    'text the requester gave: a 32-byte account written as hexadecimal looks the same as a block '
    'hash, so do not take the column as free of accounts. Read by bezent_operator.';

GRANT SELECT ON refused_deposits TO bezent_operator;
