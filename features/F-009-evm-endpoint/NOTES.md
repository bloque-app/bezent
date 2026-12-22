<!--
Copyright (c) 2026 Pagos Cube LLC
SPDX-License-Identifier: CC-BY-4.0
-->

# F-009 — notes

Decisions taken building `T-009-01` to `T-009-06`, Polygon only (implementer, 2026-10-14). Each is a reading of
the spec and the plan, not a ruling; the ones marked **for review** could be read another way. Base and BNB Chain
are configuration plus their fork tests (`M-2`).

## Where it stands

- **Built on PR #31** (F-007, merged while this was written): the endpoint writes F-007's tables
  (`observation_ranges`, `prepared_transactions`, `non_execution_proofs`) and needs `bezent_endpoint` (0019) and
  0021's grants.
- The partial work left by the stopped helper was reused after review: `rpc.rs` (provider trait, HTTP client, parsers),
  `rpc/mock.rs`, `pair.rs` (cross-checked reads, `DEC-12`), `network.rs` (identity and declarations), `config.rs`,
  `evm.rs` (delivery call, strict decoding, EIP-1559 payloads) and the fixtures. The pinned hash of block 95 400 000
  in `fixtures/endpoint.toml` was re-checked on the fork. `observe.rs`, `submit.rs`, `proof.rs`, `signal.rs`,
  `store.rs`, `main.rs`, the migration and every test are new.

## Decisions

1. **Its own role (for review)** — migration `0035_evm_endpoint_role` (numbered 0022 until PR #44 merged 0034). `bezent_evm_endpoint` is a member of
   `bezent_endpoint` `WITH INHERIT TRUE, SET FALSE` (so it has 0015, 0019 and 0021's grants, and cannot `SET ROLE`
   into it; review M1) and a trigger lets a login holding it, asked of `session_user` as well as `current_user`, write
   the records of EVM networks only (`networks.address_format = 'evm'`): observations, outcomes, ranges, final heads,
   prepared and signed transactions, proofs. It cannot write the issuing network's observations or proofs (`INV-8`).
   The other direction (the Kreivo endpoint writing an EVM network's records) needs a Kreivo role of its own; that is
   F-007's (its NOTES 27). The migration owner and a superuser write everything (`NFR-7`).
2. **Observations only from final blocks** (as F-007 decision 6). The final point is the lower of the two providers'
   `finalized` heads, with the hash both give there (`REQ-OB-1`: the network's own finality, Heimdall milestones on
   Polygon PoS). Every log's block hash must be the one both give for its height. An observation is recorded with
   its `final` outcome, and the final point in `final_heads` (the core requires it to treat a source as final); a
   final head with another hash at the same height stops everything. `AC-A2.1` and `AC-A2.3` hold because nothing
   pre-final is recorded; `REQ-OB-4`'s re-checks do not arise.
3. **Gaps** (`REQ-OB-3`, `AC-D2.3`): a range that fails (a provider error, the providers disagreeing on its logs or
   hashes, a removed log) is read again in halves down to one block; a block that cannot be read alone is a gap in
   `observation_ranges`, recorded once, and read again next step (N3, GHSA-36gm-47hq-pfx7).
4. **What is an observation** (the table in `src/observe.rs`): `Arrival`, `Conversion`/`ConversionInput`,
   `ConvertibleArrival`, `OtherArrival`, `Payout`, `Outflow`, `ZeroTransfer`, `SelfTransfer`, `UnpairedReference`,
   `UndecodedTransfer`. A `Transfer` that does not decode as ERC-20, or an amount above `u128`, is **recorded, never a
   gap**: anyone can send the vault such a token, and a gap would stop observation for good.
5. **Payout pairing** (F-008 NOTES, #9 F4): a `Reference` is a payout only when the log right before it, in the same
   transaction, is the vault's `Transfer` of an admitted origin token, above zero, to an address other than the vault.
   Recipient and amount come from that transfer. A paired `Reference` is not recorded on its own.
6. **Conversions** are matched by transaction, never by amount or time: in one transaction the vault pays a declared
   pool its convertible and that pool pays the vault the origin token. The output is `Conversion` with both amounts.
7. **A self transfer is never bindable**: its `recipient` column is empty (the address is in the detail), because the
   ingress binds a deposit to any observation with an admitted token received at the reserve address, whatever its
   event. See "Found" below.
8. **Prepared rows on an EVM network**: `valid_from_block` is the dry-run block, `valid_until_block` is `i64::MAX` (no
   expiry, `REQ-NX-1`), `checkpoint_hash` the dry-run block's hash, `call` the target followed by the calldata,
   `message = signing_payload = 0x02 ‖ rlp(fields)`; the signer signs its Keccak-256 (`secp256k1-evm`). There is never
   a `nonce-unconsumed` proof here.
9. **Preparation**: gas is the higher of the two estimates times the margin, bounded by `max_gas`; fees are twice the
   higher base fee plus the **lower** priority fee, clamped down to `priority_fee_base_multiple` times the base fee
   and up to `min_priority_fee_per_gas` (since GHSA-36gm-47hq-pfx7; Polygon PoS declares 25 gwei, 4 and a tolerance
   of 100 gwei, since honest providers often differ by more than 25 gwei under load; two answers further apart than `priority_fee_tolerance` once clamped are unknown, prepare nothing and
   are recorded in `evm_read_anomalies`), capped by `max_fee_per_gas`; a cancel adds an eighth to the clamped tip. The
   three keys are required on any chain id that is not a test network's. The lane must hold the fee. A failure is
   a failed dry run with the network's words (`fee: …`, `InsufficientBalance … fee`, `Roles: ConditionViolation(…)`).
   One preparation per order; a retry is the core's (a new order).
10. **Decode-and-compare** (`Submitter::check`): chain id, nonce, value, access list, target, calldata, gas limit and
    fees (the recorded dry run's, within bounds), and the delivery itself (role key, MultiSendCallOnly, token,
    beneficiary, amount, reference) against the order; the intent's network, purpose, reference, transfer, attempt and
    amount against the order's. A mismatch signs nothing and records a `delivery-anomaly`.
11. **The lane** (`REQ-EO-4`): one per delivery key. The next nonce is the lowest at or above the chain's (the higher
    of the two latest) that no prepared transaction with a passing dry run holds. Stated plainly: one unknown payout,
    or one prepared and never signed, holds every later payout until it executes or a cancel consumes its nonce.
12. **Cancels** (`REQ-NX-4`, **for review**): the core orders one as an intent of purpose `cancel`, payload
    `{"order": {"cancel": <signed transaction id>}, "amount": "0"}`, no reference and no `transfer_id` (so the core's
    per-attempt queries never count it). The endpoint prepares a transfer of nothing from the delivery key to itself
    at the payout's nonce, its fees above the payout's by an eighth. The signer's binding for the delivery key must
    list `cancel`. The signer signs a `cancel` only when its bytes are an EIP-1559 transfer of nothing from the key to
    itself, with no calldata and no access list (review S6). No cancel is prepared or signed while the lane holds code
    (an EIP-7702 delegation would run): that starts the compromise path (review S5).
13. **Proofs** (`src/proof.rs`): the consuming block is found by bisecting the lane's nonce from the dry-run block to
    the final point, and the lane's transaction at that nonce is identified: the same signed transaction (executed, or
    a final refusal: `refused`); a re-signed copy (executed counts; refused proves nothing); a wrapped copy (any other
    payload carrying the reference: unknown, and the compromise path when bezent did not sign it, review S2; a
    `delivery-anomaly` when it did); a recognised bezent transaction (a recorded signature over exactly its payload,
    another reference, a delivery or a cancel: `nonce-consumed-by-other`); anything else is unknown plus the compromise
    path. Before any proof the vault must be read to the final point and no observation may show the vault paying the
    reference (the EVM analogue of F-007 NOTES 21): a `Payout`, or a reference in a transaction where the vault's own
    transfer moved value. A bare emit, which anyone can make, never blocks a proof (review S1).
14. **Start-up** (`AC-I4.1`, review S4): besides chain id, pinned hash and the store's declarations, both providers at
    the final point must show the configured Roles modifier's `avatar()` and `target()` as the vault and the vault's
    `isModuleEnabled(roles)` true, and the delivery key must hold no code. Anything else fails closed.

## Found

- **EIP-7702** (for `F-014` and the signer's guards): Foundry's account 4, the test lane, carries a 7702 delegation on
  Polygon at the pinned block, so a transfer of nothing to itself runs code (the first fork run's cancel was refused
  for gas). A 7702 authorisation signed with the delivery key also consumes its nonce **with no transaction from it**;
  the prover then finds no lane transaction at the nonce and stays unknown, with the compromise path. The fork tests
  clear the delegation (`anvil_setCode`), as bezent's own key has none.
- **The ingress binds by fields, not by event** (`services/ingress/src/intake.rs`, `arrival`): any executed observation
  with an admitted token and the reserve as recipient can back a deposit. Decision 7 keeps self transfers out; the
  ingress (or the core) should also bind only `Arrival` and `Conversion`. Follow-up for F-002/F-003.

## Left

- **Core**: since issue #41 the core orders the cancel at the deadline and drives it while the transfer is in review
  (F-003 NOTES 18-23). A payout refused by the vault's allowance holds `CND-PayoutWindow`, named only from the
  structured `dry_run.violation = {status, key}` this endpoint records when both providers returned the same
  `ConditionViolation(uint8, bytes32)` revert data (PR #52 review S-2; `evm::condition_violation`,
  `DryRun::violation`). The reason keeps each provider's words, for people only.
- **The fork tests read one anvil through two URLs**: the providers' independence is shown by the mock tests only.
- **Base and BNB Chain** (`M-2`): configuration, their fork tests, and BNB Chain's finality tag.

## Review of PR #39: left for later

Fixed in the PR: M1, S1, S2, S4, S5, S6 (each has a test named after its id). Not fixed here:

- **S3, the providers' independence beyond the file path**: two `url_file`s may still hold the same URL, or the same
  vendor under two keys. Refuse a pair with the same host after reading the URLs, and better, declare a vendor per
  provider and refuse two of one vendor (`DEC-12`; `F-014` holds the production keys).
- **S7, the role**: one `bezent_evm_endpoint` serves every EVM network, so a compromised Polygon instance can write
  Base or BNB Chain records. It needs a role per EVM network (or a login-to-network table the guard reads) before
  `M-2`. The role also inherits `bezent_service` through `bezent_endpoint` (INSERT on `transfers` and the intake
  tables); give it its own grants instead. At start-up the endpoint should confirm its login holds
  `bezent_evm_endpoint` and is no superuser, and fail closed otherwise.
- **S4, the rest**: the emitter and MultiSendCallOnly are not checked against expected code hashes at start-up.
- **S6, the rest** (F-005 follow-up): the signer does not decode a payout to check that its amount is the intent's
  `amount`.
- **N1** compare the per-provider `finalized` hashes with the cross-checked header at that height; **N2** pass the
  follower's head to the prover; **N3** split a range that keeps failing, and de-duplicate gap rows by range, not by
  reason text; **N4** a zero `Transfer` into the vault is an `Arrival` of 0 (classify as `ZeroTransfer`, recipient
  empty); **N5** an origin-token `Outflow` with no reference breaks `INV-14` and is only recorded (raise an anomaly,
  or F-004 reconciles it); **N6** admission (`REQ-AS-7`) should exclude fee-on-transfer and rebasing tokens; **N7**
  the bisection's `hi - lo` should use checked arithmetic; **N8** a cancel capped at `max_fee_per_gas` cannot replace
  a payout already at the cap; **N9** document how a rotated-out lane's live transactions are drained.

### Second review of PR #39

- **MF1, #38**: migration `0036_delivery_pairing` pairs a delivery's two steps in the store: a prepared transaction
  answers an order on that order's network (the EVM endpoint prepares EVM orders only, any other endpoint never one);
  a signing intent names a prepared transaction of its own order (network, transfer, attempt, purpose, reference,
  scope). The owner's session is exempt from the intent check, because a restore loads `intents` before
  `prepared_transactions` (NFR-7). `0035` maps a prepared row to its order's network and pins its guards'
  `search_path`. The core and both endpoints read only preparations on the order's own network, and the signer binds
  an EVM key only to a network that declares a `chain_id`, a Kreivo key only to one that does not.
- **SF1**: before each preparation and signature the endpoint raises the compromise path when the lane's nonce is past
  every nonce bezent signed plus one, or the lane holds code. A lane bezent never signed for raises nothing on its
  nonce (as the Kreivo endpoint's S4). Since amendment 0022's P2 (ruled 2026-11-06) only on **both** providers' word:
  each provider's latest nonce and code are read on their own (`Pair::latest_nonces`, `Pair::codes`), and one provider's
  report, or a read that fails, is unknown: it pages `lane-use-unknown` (a log line, once an hour per lane and read),
  raises and pauses nothing, and nothing is prepared or signed from the lane until they agree. Preparation still takes
  the higher of the two nonces, and the start-up check still refuses a lane with code on either.
- **SF2**: the signer signs a cancel only on its network's `chain_id`, with gas 21000 and fees within the network's
  `cancel_max_fee_per_gas`.
- **0034 (PR #44)**: the endpoint writes `observations.kind` (`observe::kind`; `transaction` for its signed
  transactions, whose detail no longer names an `event`), and `0035` registers its scope (`bezent_evm_endpoint`,
  origin, `evm`). **Deployment:** the EVM endpoint's login must hold `bezent_evm_endpoint`, each EVM network be
  declared with `role = 'origin'` and `address_format = 'evm'`, and the signer's EVM networks declare `chain_id` (and
  `cancel_max_fee_per_gas` where `cancel` is bound), or the endpoint records nothing and the signer refuses to start.

### Third review of PR #39

- **MF-A, #38**: migration `0037_signing_intent_bytes`: any intent carrying `message` or `prepared` must name a
  prepared transaction whose dry run passed, of its own order (as 0036), carry exactly its `message` and its order's
  `amount`. The signer reads the named prepared transaction itself (it now holds `SELECT` on `prepared_transactions`)
  and refuses (`Refusal::NotPrepared`) unless bytes, amount, order and network all match.
- **SF-A**: no session is exempt from that check any more, the owner's and a superuser's included. Plain `pg_dump`
  creates triggers after the data, so the restore drill (which restores signing intents) needs no exemption.
- **SF-B**: an EVM key, by key id and by public key, binds to one network only: the signer refuses such a
  configuration, and `0038_evm_key_one_network` refuses a signature (or an EVM prepared transaction's lane) on a
  second network. The signer reads every EVM intent's chain id (`Refusal::ChainId`); the endpoint already compares
  the payload's chain id with its network's.
- Not done here: the reviewer's suggested start-up login check for the core and both endpoints (no superuser, no
  table owner), and N4 and the zero-value `paid` note on observation kinds.

## GHSA-36gm-47hq-pfx7: observation a stranger could stall (2026-12-04)

The `Transfer` queries asked every contract for transfers to and from the vault, and a failed range was retried at the
same size for good. One transaction of junk `Transfer(x, vault, 1)` logs past a provider's result cap stopped the
watermark, every arrival and every payout proof. Fixed:

- The watermark's queries name their contracts: the admitted origin tokens and convertibles (`Watch::watched_tokens`),
  the directing contracts, the admitted tokens' `Upgraded`. The emitter is anyone's to call, so the watermark takes its
  `Reference`s only from the receipts of transactions in which the vault sent a watched token (`Rpc::receipt_logs`).
- **Other tokens** are still recorded (`OtherArrival`, which a refund may name, `REQ-IN-6`; `UndecodedTransfer`; bare
  `UnpairedReference`s): by a stream of their own, up to the watermark, in `other_token_ranges` (migration 0152). A
  block it cannot read alone is a gap there, passed, and retried hourly; it never holds the watermark or a proof. A
  zero `Transfer` of an other token is not recorded; a `Transfer` from the vault of an other token is not read.
- A failing range is halved down to one block before it is a gap (N3).
- **N4**: a watched token's zero `Transfer` into the vault is a `ZeroTransfer`, no recipient, never an `Arrival`. A
  zero payment to a pool no longer makes the pool's transfer to the vault a `Conversion`.
- The priority fee is the lower of the two providers' (decision 9).

**Fix round** (review r2-evm-review of the private fix, 2026-12-04):

- The migration is **0152** (bezent#162 holds 0151).
- **Priority fee**: the lower of the two, clamped up to the network's declared floor and down to a declared multiple
  of the base fee (decision 9). A provider answering 0 can no longer make payouts and their cancels pay a tip that
  never lands; one answering a fortune cannot raise the fee past the multiple. Answers further apart than the
  declared tolerance are unknown, and every such pass is a `priority-fee-disagreement` row in `evm_read_anomalies`,
  counted by `ops_observables()` as `evm_read_anomalies_last_hour`, so a lane held by a provider is seen.
- **The other tokens' stream runs last**: a pass follows, prepares, signs, resends and proves, then gives the stream
  at most `other_budget_ms` (20 s). Nothing it reads can delay a payout or a proof.
- **Gaps of the stream** are filled by a read of exactly their blocks (an equality on an index), carry their tries
  (one `gap` row per try, `other_token_gaps.tries`), are retried at most one a pass, and are given up after
  `other_gap_max_tries` (24, a day): an `abandoned` row and an `other-token-gap-abandoned` read anomaly. The
  stream's open gaps are `other_token_open_gaps` in `ops_observables()`.
- **Halving** was for a provider's size limit and for the two providers disagreeing only (superseded by fix round
  2, H1, below).
- **Receipts** are compared on the logs read from them only (the emitter's references, the vault's transfers out).
- **S1 for a removed token**: the vault's `Transfer`s out are read for every token ever admitted on the network
  (`admitted_token_history`, kept by a trigger on `admitted_tokens`), so a payout's proof stays unknown when the
  vault moved a token no longer admitted beside its reference.
- **Catch-up**: 0152 seeds `other_token_ranges` with one read range per EVM origin network up to its watermark (the
  endpoint before it read every token's transfers that far), and indexes `observations (network, block_number)`.

**Fix round 2** (review r7-evm-final-review, 2026-12-05):

- **H1, halving on any failure**: the walk halves a range that fails for any reason but a failed connection (DNS,
  TCP, TLS: `rpc::CONNECTION_FAILED`) or a rate limit (HTTP 429), since a public provider answers a range too heavy
  for it with a timeout, a 5xx or a cap in words of its own (the round before halved only on recognised cap words; a
  flood of zero-value transfers of the admitted token into the vault could then hold the watermark for good). Each
  halving ends the step (`Step::Narrowed`), which beats the health check, and the next step goes on at the halved
  size (`observe::Memory`, kept from pass to pass in the process), so a range is read or is one block within
  `halvings(max_range)` failed reads (7 at 100 blocks), never 7 timeouts in one step past the health allowance. A
  one-block range that still fails is a gap, as before.
- **M1, the other stream's budget never cuts a read unrecorded**: `other_budget_ms` is the time after which the stream
  starts no read; a read in flight ends, or is cut at `OTHER_READ_LIMIT` (65 s: two request timeouts and a margin) and
  recorded as a failed try of its range. A range the stream cannot narrow in its budget is recorded as a gap and
  passed, so the stream never stops on one range. `other_budget_ms` is at most 50 000 (budget and one read stay
  within the 120 s health allowance); a pass at the final point beats the health check before the stream.
  `ops_observables()` has `other_token_lag_blocks` (the watermark less the stream's frontier), with an alarm in
  `deploy/runbooks/alerts.md`.
- **L1**: Polygon's suggested `priority_fee_tolerance` is 100 gwei (fixtures and examples).
- **L2**: a gap of more than one block that fails again for a reason a smaller range may not have is split: a `split`
  row of its blocks ends it, and each half is a gap of its own (its first try), so a junk block hides only itself.
- **L3**: the search for a gap to retry walks the distinct gaps through the `gap` rows' index, at most 256 per pass,
  going on where the last search stopped; it never scans or groups every `gap` row.

**Fix round 3** (review r10-evm-final2, 2026-12-05):

- **A, the other stream only after a beat**: the other tokens' stream runs only in a pass whose walk reached the
  final point, right after that pass's beat. A pass whose pair failed (a gap, no final point) does not run it: its
  reads would go through the same failing pair, and with no beat before them one hanging provider could push the
  health check past its allowance over two failing passes. The next pass that reaches the final point reads what the
  stream owes. So budget and one read (at most 50 s + 65 s) always follow a beat and fit the 120 s allowance.
- **B, grow back after a streak**: the walk doubles its range size only after `GROW_AFTER` (4) ranges read in a row
  at the current size; any failure starts the count again. Under a flood that fails every range wider than `n`
  blocks, the walk settles at or under `n` and pays one failed read per four good ones, not one per good read (at a
  30 s timeout and `n` = 16: about 1.3 blocks/s instead of 0.4, against Polygon's 0.5).
- **C, refusals by kind**: a failed connection or a rate limit is told by the transport's own types (reqwest's
  failure to connect, the HTTP status 429: `rpc::Fault` on `RpcError` and `pair::Read::Unavailable`), never by the
  error's text, which carries a JSON-RPC error's message verbatim; a provider whose message says "HTTP 429" is halved
  like any other failure. A range refused `REFUSALS_BEFORE_HALVING` (3) times in a row from the same block is still a
  gap (no beat, the next pass reads through another pair), and the next try reads it at half the size, so no kind of
  failure holds the walk at one size for good.

Left: a gap retry of the other tokens' stream is not budgeted and runs before its forward reads, so many due gaps
whose retries time out can starve the forward reads (review r10 D; visible in `other_token_lag_blocks`); a follow-up.
The other stream does not yet halve a range refused again and again (it records the gap and retries it later).
A watched token's own logs still have to fit a provider's cap one block at a time. Gas bounds them, but not to "a
few thousand" (the estimate of an earlier round, which was too low): a contract looping the admitted token's
`transfer(vault, 0)` with every slot warm pays about 3 000 to 4 500 gas a call (the `LOG3` at 1 756, about six warm
reads, the call overhead), so one 45 M-gas block (the limit is assumed, not checked) holds some 10 000 to 15 000
`Transfer(*, vault)` logs, against the 10 000-result `eth_getLogs` caps common among providers (the real caps of the
production providers are not verified: confirming them on a fork or testnet, never against a live provider, is a
recorded follow-up of review rw-36gm F2). If every pair holds a provider whose cap is below that count, such a block
stays a one-block gap on every pass: the watermark and the proofs wait (fail closed, nothing admitted is skipped), the
health check fails and the endpoint restarts in a loop until an operator adds a provider with a higher cap or none
(`deploy/runbooks/alerts.md`, "A one-block gap that never reads"). A fallback that reads a one-block range's
receipts, and filters locally, would remove the dependence on the cap; it is not built. A stream of junk an attacker
pays for, if the providers answer it, is still recorded; the deployment's configuration must declare the three priority fee keys before this build starts on a
production network.

## M-2: Base and BNB Chain (implementer, 2026-11-03, issue #30)

The endpoint is network-agnostic already (chain id, vault, lane, providers and the signer link are all
configuration), so a network is an instance, not code. What `M-2` added:

- **Example configurations** `fixtures/base-sepolia.toml` (chain 84532) and `fixtures/bsc-testnet.toml` (chain 97),
  each pinned at a block that both of two public providers served with one hash (read 2026-11-03), each with its own
  lane key (Foundry test accounts 8 and 9), secret paths and placeholder vault. `tests/instances.rs` loads all three
  and fails if any two share a network, chain id, pinned hash, lane key, delivery address, vault or secret path
  (`DEC-8`, `REQ-KY-1`).
- **Finality on BNB Chain** (`REQ-OB-1`): the testnet providers serve the `finalized` tag (fast finality), as Base
  Sepolia does (L1-finalized), so the follower's rule is unchanged. Checked by a keyless `eth_getBlockByNumber`.
- **S7, one login per network** (migration `0056_evm_endpoint_networks`): `evm_endpoint_networks (login, network)`,
  written by the owner only. The guard of 0035 now refuses a record of an EVM network unless every login in play
  (`session_user`, `current_user`) is mapped to it; a login holding the role with no row records nothing. Existing
  deployments keep working: the migration maps every login that holds the role to the EVM networks declared at that
  moment. **Deployment:** each new instance's login needs its row before it can record: the migration owner inserts one row per login and network before starting the instance, and the endpoint refuses to start without it (`network::check_mapping`). A login backfilled by 0056 holds a row for every EVM network declared at that time; delete the surplus. (README, "Bring every login to its role alone".) The role still inherits
  `bezent_service`'s grants through `bezent_endpoint` (S7's second half) and is unchanged.
- **Signer**: no code change. `services/signer/tests/evm_instances.rs` extends the central fixture in memory with
  one caller per instance (own certificate name, token and `allow` of its own network, `payout` and `cancel`) and
  asserts `permits` is true only for the instance's own network, never `*`, and that a name with another instance's
  token is not recognised. A `window_cap` for an EVM key is in the **origin token's** minor units (1 BTCB is 10^18),
  not the bridged asset's.
- **A bug found by the boundary tests, fixed in the same migration** (`REQ-AS-9`): the store's guard of mint orders
  (0049/0050) expected `floor(arrival / ratio)` in `NUMERIC`, whose division rounds to about sixteen significant
  digits. For an arrival of 9999999999999999999999 BTCB units (ratio 10^10) it expected 10^12, one more than the exact
  floor 999999999999: it refused the core's correct mint (the deposit stuck, retried every cycle) and would have accepted
  an order one minor unit over. The same shape hits any bBTC arrival of about 0.99999999999999999 BTC or more with a
  long run of nines. Migration 0056 replaces it with `div`, the exact integer quotient.
- **Scaling** (`REQ-AS-9`, `REQ-AS-10`): already in the core (mint floors, the book posts the remainder, a payout is
  the redeemed amount times the ratio, checked). `services/core/tests/scaling.rs` drives bBTC as the plan declares it
  (8 against 18, ratio 10^10) through the store at the boundaries (r, r+1, 2r-1, 2r, 2r+1, just under 1 BTC, the
  largest the route takes) and seeded values. An arrival under one ratio mints nothing, and a probe showed what the
  core did with a deposit of one: it ordered a mint of 0, the transfer sat in `Source-Final` for good, and the
  remainder stayed in owed mint, never in surplus. `REQ-LM-1` settles it (a route's minimum is at least one minor
  unit of the bridged asset, in the origin token, and the request is refused below it), but 0010 only checked
  `minimum >= 1`. Migration 0057 refuses a route under its ratio, whichever of the route and the token's precision
  is declared last. **Open question for the owner:** an arrival under one ratio that is already bound (a route
  declared before 0057, or any future path that binds one) still orders a mint of 0; the spec does not say whether the
  core should instead book the whole arrival as surplus and complete, or hold a named condition. Not invented here.

- **Fork tests on each network** (`tests/fork.rs`, now generic over a `Net`): the four scenarios (start-up identity,
  the vault's Roles check, an arrival then a payout with its reference, a forced non-execution and a wrapped copy)
  run on Polygon, Base (EURC, 6 decimals) and BNB Chain (BTCB, 18 decimals) at the blocks of `e2e/evm/forks.env`, whose
  hashes were read from two public providers. The vault is deployed on each fork by `DeployVault` with that network's
  configuration (no conversion member where there is no venue). The balance slot of the token is found by probing, not
  assumed. On BNB Chain the payout is 12 345 678 units of bBTC times 10^10 (`REQ-AS-10`), received exactly, and the
  arrival keeps its remainder (`REQ-AS-9`: the endpoint records the arrival whole, the core scales). Run with
  `BEZENT_EVM_FORK_URL` (Polygon), `BEZENT_EVM_FORK_URL_BASE`, `BEZENT_EVM_FORK_URL_BSC`; public archive endpoints
  rate-limit parallel forks, so pass `-- --test-threads=1` on BNB Chain's.

### Open for the owner (needs a deployment, a funded key or a ruling)

- **The testnet vaults**: Safe, Roles and emitter on Base Sepolia and BNB Chain testnet (`contracts/evm`, `DeployVault`),
  the lane keys and their funding, two providers each, and the signer's entries for them. Until then the exit criteria
  "bEURC on Base Sepolia and bBTC on BNB Chain testnet pass the `M-1` criteria" cannot run on a testnet.
- **bEURC's token**: Circle's EURC on Base Sepolia, `0x808456652fdb597867f38412077A9182bf77359F` (6 decimals, symbol
  `EURC`, checked on chain). **bBTC's token**: Binance's BTCB (`0x7130…ad9c`, 18 decimals) has no code on BNB Chain
  testnet. A token symbolled `BTCB` with 18 decimals exists there (`0xA808…B8e4`), but nothing shows Binance issued it,
  and `REQ-AS-3` (one issuer per bridged asset) means a stand-in token is the owner's ruling, not an implementation choice.
