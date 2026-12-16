<!--
Copyright (c) 2026 Pagos Cube LLC
SPDX-License-Identifier: CC-BY-4.0
-->

# F-007 — notes

Decisions taken building `T-007-01` to `T-007-04` (implementer, 2026-10-13). Each is a reading of the spec and
plan, not a ruling; the ones marked **for review** are where the plan could be read another way.

## Decisions

1. **Two intents per delivery, both the core's (for review).** The plan says "for a recorded intent, build the
   extrinsic … record the exact bytes, get the signature". F-005 settled that only the core records intents
   (`INV-9`, review S5) and that the signer signs the intent's `message` as it is (F-005 NOTES, decision 2). The
   endpoint builds the message (only it reads the chain), so it cannot be in the first intent. The flow is:
   the core records an **order** (`mint` or `refund-mint`, the reference, `{"order": {…}, "amount"}`, no
   `message`, so the signer refuses it); the endpoint **prepares** it (call, lane nonce, era born at the
   finalized head, dry run) into `prepared_transactions`; the core records the **signing intent**
   (`submit::signing_intent_payload`: `message`, `amount`, `prepared`); the endpoint asks for its signature,
   persists the signed extrinsic, submits. The core's two steps are `F-003`'s; the tests play them as the
   `bezent_core` role. The endpoint never gains `bezent_core`.
2. **The endpoint checks the bytes against the order before asking for a signature.** The signing intent must
   name a prepared transaction whose dry run passed and whose era is live, carry exactly its message, and that
   message must be its payload's; the call must decode to the contract message the order asks for, to the
   configured contract, with value zero; amount, purpose and reference must be the order's. This is the
   endpoint half of issue #23 (decode the payload) for Kreivo; the signer's own decoding is still open there.
3. **The endpoint hashes payloads over 256 bytes** (F-005 NOTES, N7): `message` is the BLAKE2b-256 of the
   signing payload when the payload is longer, as `sp_runtime` signs. A mint's payload is near that length.
4. **The transaction is a signed v4 extrinsic from the delivery key's own account**, with Kreivo 0.17.1's
   extensions (`PassAuthenticate: None` first; read from the runtime at `87f8728`). The format is written from
   Kreivo's source; it is first exercised against a real node in `T-013-05`. **Which runtimes it is built for**
   (issue #104; this replaces "a runtime of another `spec_version` is refused"): not a list of spec versions, since
   Kreivo keeps upgrading and most upgrades leave the format alone, but a `transaction_version` in
   `kreivo::TRANSACTION_VERSIONS` (13, spec 134; 14, spec 136, Kreivo 0.18.1, where two `CommunitiesManager` calls
   were removed), **and** the runtime's own metadata (V15, the light client's proven runtime call at the finalized
   head) matching item by item what the endpoint writes and reads by position (`format::check`): extrinsic version 4;
   `MultiAddress::Id`; `MultiSignature`'s first three variants; the ten extensions, in order, with each one's
   explicit and implicit data; `Contracts` at 80, `call` at 6 and its five arguments; `ContractsApi_call`'s inputs and
   the part of its result that is read. The `Some` arms the endpoint never writes are not compared. Spec 136's fee
   wrapper is `ChargeUsageSubscription` where 134's was `ChargeGasTxPayment`; both add no data. Spec 136's format
   was checked against Kreivo mainnet (read-only, 2026-11-06): a mint signed by a throwaway account at (136, 14) is
   refused by `TaggedTransactionQueue_validate_transaction` only for its fee, and at (136, 13) as `BadProof`. The
   **gate** (`submit::Gate`) also requires the contract's `roles().delivery` to be the lane's account, so a key
   rotated before governance moves the role spends no order's dry run on `Unauthorised` (item 5). The three
   conditions (transaction version, metadata, role) are read independently, so each is judged live whatever
   the others say, and every one that fails is named in the reason. A chain that answers what the endpoint
   cannot use (a `roles()` that does not decode, a runtime with no V15 metadata) has answered: the gate is
   **closed** with that reason, and nothing is built or recorded before a signature. Only a chain that does
   not answer leaves it **unavailable**, which is asked again; it is logged at warn level once it has stayed
   so for five minutes (`submit::UNAVAILABLE_WARN_AFTER`, about twenty-five blocks, longer than a light
   client's resync or a slow provider) and again for each further five. The order waits, observation, supply
   readings and proofs go on, and each change of state is logged once (an error while closed). It is also a
   metric, `submission_gate_state` (0 open, 1 closed; unknown, left out of the line, while it cannot be
   judged), written once a minute from a fresh judgement and not a liveness matter (`deploy/runbooks/alerts.md`).
   It is judged again whenever the runtime's version changes, and before each preparation and signature, once
   per block. A payload prepared under one runtime and signed under another is stale, as before (item 14).
   Limits: the metadata is read whole (about 450 KB) once per finalized block that is judged, including while
   the role is wrong, since the format is checked live whatever the role says.
5. **One attempt per order, plus fresh eras.** A failed dry run is recorded and the order is not prepared again:
   retrying is the core's (a new order). An order whose prepared transaction expired *unsigned* is prepared
   again (attempt n+1); nothing could have executed. A signed one blocks every new attempt for its reference
   until a non-execution proof is recorded (`REQ-EO-1`). Today the signer still refuses a second signature
   for the same reference (issue #24, amendment 0009 unruled), so a retry after non-execution cannot be signed
   yet; nothing here works around that.
6. **Observations are recorded only from final blocks**, so each one gets its `final` outcome in the same
   transaction; `REQ-OB-4`'s re-checking before finality does not arise for this endpoint.
7. **Gaps live in the store** (migration `0018_kreivo_endpoint`): `observation_ranges` (append-only) with views
   `observation_watermarks` and `observation_gaps`. A trigger refuses a read range that starts past the
   watermark, so moving past a gap is impossible at the store layer, whatever the code does. An event
   sequence that jumps, an event that does not decode, a block that cannot be read, or a backlog longer than
   `max_walk` is a gap; the same open gap is not recorded twice.
8. **Signature topics are computed, not read from metadata**: ink! 5 hashes `Name(type,…)` with the field
   types as the contract source writes them (`EVENT_SIGNATURES` in `src/kreivo.rs`). A change to an event's
   fields in `contracts/bezent` must change that table; an unknown topic is a gap, never a guess.
9. **Non-execution by nonce.** Inclusion consumes the sender's nonce whatever the dispatch result, so: nonce at
   the final block not past `N` and the era ended there, not executed; consumed at block `X` by a transaction
   that is not this one, not executed; included and refused, not executed once final (`REQ-NX-1`). The
   consuming block is found by walking parent hashes back from the finalized head and bisecting the nonce.
   Inclusions are recorded as observations of kind `transaction` (`REQ-OB-6`).
10. **AC-I1.2 from chain data.** When another transaction of the delivery key consumed a lane nonce, it is
    decoded and handed to `bezent_signer::compromise::check` (F-005 review N6): one that answers no intent
    bezent recorded appends `key-compromise` and the global `pause-requested`.
11. **The lane** (`REQ-EO-4`): one per delivery key, every mint and refund mint of the network in it, in nonce
    order. Stated plainly: one unknown transaction holds every later one for up to its era (64 blocks, about six
    and a half minutes), since nonces are consecutive. `REQ-EO-4`'s SHOULD is met only within that bound; more
    lanes would need more delivery keys, which the contract's single delivery role does not allow.
12. **Light client only**: subxt 0.44 over smoldot-light 5.0 and smoldot 7.0 from crates.io (the fork this
    started on, `[patch.crates-io]`, aledgent#121, was dropped once smoldot#3395 was released; bezent#149), behind the default feature `light-client`. No RPC fallback was added. Every test runs against
    `chain::fake::FakeChain`; nothing reaches a network. The pinned chain spec is Kreivo's light spec, copied
    from aledgent's canary; the relay chain's spec is a deployment file (`relay_chain_spec`), not committed.
    *Superseded for history by item 32 (issue #49): old state comes from archive nodes, verified.*

## Review fixes (PR #31, security review of `58dab73`)

13. **M1: the nonce's consumer is identified before anything is proven** (supersedes the "different
    transaction" part of 9 and 10). At the consuming block `X`, the extrinsic from the lane account with nonce
    `N` is decoded. The same signed payload (sender, era, nonce, tip, call), whatever its signature, is this
    transaction: its result is ours (`Executed` or `Refused`), and a copy whose signature the signer did not
    record also starts the compromise path. Another payload proves `nonce-consumed-by-other` only when its
    call does not carry this reference to the contract and the intent its signature answers (if any) is not
    for this reference; otherwise the outcome stays unknown and a `delivery-anomaly` is recorded (`INV-8`).
    No decodable lane extrinsic in `X` is unknown plus the compromise path. The compromise check runs before
    the proof is written; observation and proof are one transaction; a store error fails the step and the
    next one looks again. A store index allows one signing intent per prepared transaction (migration `0019_endpoint_role`).
14. **M2: the whole signing payload is decoded before a signature** (`Submitter::check_payload`): call (the
    order's message, value zero, the recorded dry run's limits, a storage deposit limit), era (mortal,
    `MAX_ERA`, born at the dry-run block, a block of the finalized chain at most `MAX_ERA` back), nonce (the
    row's, not consumed, every nonce below it held by a live prepared transaction of the lane, no other live
    signed transaction at it), no tip, no `PassAuthenticate`, no fee asset, a known spec and its transaction
    version (the finalized head's), the network's genesis; then the payload rebuilt from all of that must be
    the same bytes. The prover takes nonce and era from the persisted extrinsic and the birth block from the
    prepared payload (whose signature by the lane key it checks) and the chain; rows that disagree are an
    anomaly and prove nothing. "The lane's expected nonce" is read as above, so a later nonce may be signed
    while an earlier prepared one is unsigned (`req_eo_4` keeps that); a gap is refused.
15. **S1: `bezent_endpoint`** (migration `0019_endpoint_role`), a member of `bezent_service`, alone may insert proofs, prepared
    transactions and read ranges. The endpoint's login is a member of `bezent_endpoint`; the ingress and the
    core are not.
16. **S2:** the proof trigger also requires signer, nonce and expiry to be the prepared transaction's.
17. **S3, S4: signals are rows, written once** ([`signal`](../../services/kreivo-endpoint/src/signal.rs)):
    `key-compromise` plus `pause-requested` through `bezent_signer::compromise` (its `raise` is now public),
    or `delivery-anomaly` for bytes that do not answer their rows; deduplicated by coordinate or key, never
    only a log line. The signer answering with another key, or a signature that is not the lane key's, starts
    the compromise path. At preparation, a chain nonce past every nonce bezent signed (the key used while the
    lane was idle) starts it too.
18. **S5:** `relay_genesis` is declared with `relay_chain_spec`; a chain spec that names a relay chain needs
    both, the relay spec's genesis must be the declared one and its `id` the chain spec's `relay_chain`, or the
    start fails closed (`--check` too). The fixtures carry Kusama's identity only.
19. **Note, max_walk gap:** its reason no longer carries a block count, so the same open gap is recorded once.

## Second review fixes (PR #31, verification review of `e0ef566`)

20. **M1-bis: a consumer bezent did not sign is never proof** (supersedes the "another payload" part of 13).
    The nonce's consumer proves `nonce-consumed-by-other` only when it is a recognised bezent transaction: its
    signature answers an intent bezent recorded, its call is a direct `Contracts::call` of `mint` or
    `refund_mint` to the contract for that intent's reference, and that reference is not this one. A consumer
    whose signature answers nothing is unknown (the compromise path is raised as before): a wrapper such as
    `Utility::batch`, `batch_all`, `force_batch`, `Proxy::proxy`, a multisig or `dispatch_as` can carry this
    reference with the lane as origin, and no wrapper is read into. A recorded signature over anything else is
    unknown plus a `delivery-anomaly`. A re-signed copy bezent did not sign still counts when it executed, but
    its refusal proves nothing. "Our reference" is decoded from the signed call and must be the intent's.
21. **The contract agrees before any proof** (closes that item of issue #33). Every `NotExecuted` is checked
    against the contract at the proof's final block through `ContractsApi_call`: `mint_reference_used(reference)`
    for a mint, `redemption(redeemer, reference)`'s `refunded` flag for a refund mint (a redemption the contract
    does not hold was never refunded; it never removes one). A used reference writes no proof and records a
    `delivery-anomaly`; an answer that fails or does not decode is unknown. It catches a mint at another nonce and
    calls that never consume the lane's nonce. `FakeChain` now keeps the contract's state per block and answers
    both getters.
22. **S-a, S-b: who writes signals and the issuing network's observations** (migration `0020_signal_writers`). An `event_log` row of kind `key-compromise`, `pause-requested` or
    `delivery-anomaly` is appended only by a login holding `bezent_endpoint` or `bezent_core`, so the ingress
    cannot write one in advance and suppress the real signal. Observations and outcomes of any network that is
    not a declared origin network are inserted only by a login holding `bezent_endpoint`, so the ingress cannot
    forge the `transaction` observation that silences the prover. The migration owner keeps both. No grant was
    added: the core's login holds `bezent_service` and `bezent_core`, which the signer's tests now model with a
    test role (`core_login_for_tests`, as F-003's tests do); the link test's `SET ROLE` became `SET LOCAL ROLE`
    in a transaction (#27).
23. **S-c, S-d: the relay checkpoint and the `para_id` are pinned** (`AC-I4.1`). `relay_checkpoint` is the
    BLAKE2b-256 of the canonical JSON (keys sorted, no whitespace) of the relay spec's `checkpoint` and
    `lightSyncState` fields, whichever it has: smoldot warp-syncs from it and trusts its GRANDPA set. It is
    required when the relay spec has one and refused when it has none (the genesis is then the trust root); a
    mismatch prints the spec's hash, so an operator pins it from `--check`. `para_id` is required with
    `relay_chain_spec`, and the chain spec's `para_id` must equal it. Either mismatch exits 1 before anything is
    read, `--check` included. The fixtures declare `para_id = 2281`; the identity fixture has no checkpoint.

## Integration with F-003 (after PR #32 merged)

24. **Numbering.** PR #32 merged first with `0014_lifecycle`, `0015_lifecycle_review` and
    `0017_lifecycle_verification`; this feature's migrations follow them in their own order:
    `0018_kreivo_endpoint`, `0019_endpoint_role`, `0020_signal_writers`. None runs before 0017 on a
    fresh database. `0015` already makes `bezent_endpoint` the way `0019` does (`IF NOT EXISTS`), so
    both apply in either state.
25. **The core reads the real tables** (migration `0021_delivery_integration`). `attempt_proof` and
    `attempt_gate_open` read `non_execution_proofs` directly instead of through `to_regclass` and
    dynamic SQL, with 0017's behaviour, owner and grants; the core's engine no longer checks that
    `prepared_transactions` exists. F-003's test-only copy of the two tables is removed; the store,
    signer and core tests now record the order and a prepared transaction before a signing intent,
    so their proofs pass `0019`'s guard (S2).
26. **End to end** (`tests/delivery.rs`): the core service records the order, the endpoint prepares
    it on the in-memory chain, the core records the signing intent over the recorded bytes, the
    endpoint has it signed over the signer's link, checks it, persists and submits it, and the core
    verifies the signature and moves the transfer to `Delivering` on that record. Each step on its
    own role: the core's login, `bezent_endpoint`, `bezent_signer`.
27. **Grants** (issues #33, #35, part). Only `bezent_endpoint` inserts `signed_transactions`,
    `observations` and `observation_outcomes`, for every network; the ingress and the core no
    longer can (0020's issuing-network guard stays, as a second check). No F-007 function is
    PUBLIC's (0017's F1): the trigger functions go to no role, `bezent_writer_holds` to
    `bezent_service`, as their triggers run it as the inserting login. Still open: the ingress's
    own tables (`intake`, `intake_answers`, `relayed_instructions`) and `transfers`/`transitions`
    are writable by every `bezent_service` member, since there is no ingress role yet; one
    endpoint role serves every network, so the Kreivo endpoint's login could write an origin
    network's observations (one role per endpoint when F-009 lands); `event_log` stays open to every
    service; the core's own role is not separated from `bezent_service` for reading.

## Follow-ups of issue #24 (formerly #33)

28. **The contract's code hash is pinned and checked at start-up** (`AC-I4.1`, `REQ-IC-1`; closes review S5). The
    configuration names `contract_code_hash`, the code hash of the build deployed at `contract` (required, like
    `genesis`; the contract job of CI prints the hash of the public build). **The value to configure for the live Kreivo
    contract is `0xe89943fbbed677f2e33fde16e4877c84bf339354d05c796accf97614e2fb24ad`.** It equals the code hash of the
    public CI build of PR #40 (run 39369032023, artifact `bezent-contract`: the bundle's `source.hash`, and the BLAKE2b-256
    of its code blob); a different value stops the endpoint at start, which is the intended failure. After the genesis check, before anything
    is read or built, the endpoint reads `Contracts::ContractInfoOf(contract).code_hash` at the finalized head
    (`Chain::contract_code_hash`) and refuses to start, exit 1, on another hash, on no contract there, or on a chain
    that cannot say. It is read once, at start: a contract upgraded in place (`set_code_hash`) is a change of
    configuration, then a restart. The light-client read goes by field name through subxt's dynamic storage, like the
    nonce and the asset supply; its storage layout was checked read-only against Kreivo mainnet (the instance's
    `ContractInfoOf` holds the trie id, then the 32-byte code hash), and it runs for real only in `T-013-05`.
    The fixtures carry a test value.
29. **The contract's own used-reference state is read before every proof** (the first item of issue #24; done by
    item 21, and tested by `m1_bis_a_used_reference_is_never_proven_not_executed` and
    `m1_bis_a_refunded_redemption_is_never_proven_not_executed`): `mint_reference_used` for a mint, the redemption's
    `refunded` flag for a refund mint, at the proof's final block; a used reference writes no proof and a
    `delivery-anomaly`.
30. **Grants** (the third item): narrowed by migration 0045 (issues #35, #46). `bezent_service` and `bezent_endpoint`
    hold nothing; only the two endpoint roles insert observations, outcomes and signed transactions (their guards
    hold each to its networks, 0035, 0049); the signer reads the signed transactions' ids only. `grant_matrix` asserts
    every role's privileges.
31. **The core surfaces `delivery-anomaly`** (the fourth item): F-003 NOTES, "Delivery anomalies".

## Left from the review (each over the ~30-line budget, or outside this feature)

- **Contract code hash at start-up** (S5): done, item 28.
- **S1 follow-up** (issue #33): done for `signed_transactions` and observations (27); per-endpoint roles: 0034, 0035,
  0045.
- **The core** (`F-003`) must surface `delivery-anomaly` rows (to `Needs-Review`): done, F-003 NOTES, "Delivery anomalies".
- **Restart after the chain passes `start_block + max_walk`**: `start_anchor` bounds only the distance still to walk (from the lowest
  stored anchor at or above `start_block`, else from the head), so a caught-up endpoint restarts at any height.
- **A gap longer than `max_walk`** stays closed and stalls the follower until `max_walk` is raised.
- **A nonce consumed before the era's birth** stays unknown. M2 makes it unreachable for anything signed now
  (at signing the nonce is at least the chain's at a finalized block at or after the birth).
- **The bisect reads state** up to the era's age; past `light_client_depth` it is read from the archive (item 32).
  Scanning block bodies in the era window for (lane, `N`) would not need old state.
- **`T-013-05`** should assert that `tx_hash` matches the body item `chain_getBlock` returns: `FakeChain`
  hashes the way it encodes.

## History from archive nodes (issue #49)

32. **Where history is read.** Checked against the code and against Kreivo mainnet (read-only, 2026-10-22). Most reads
    are at the finalized head and need no history: the supply readings, the contract's code hash at start-up, every
    `ContractsApi_call` (dry runs; the used-reference check runs at the proof's final block, which is always the
    finalized head the prover looked from), the runtime version and the lane nonce at preparation. History is read in
    two places only: the follower (`ancestry` headers from the finalized head back to the watermark, then
    `Timestamp::Now` and `System::Events` of every block; on a first start back to the contract's instantiation,
    block 39,867,043, about 81,000 blocks behind the head on 2026-10-22 and 14,000 more a day), and the prover after a
    downtime longer than the light client's reach (the era's birth header, the nonce bisect, the consuming block's
    body and events). No runtime call is ever made at an old block.
33. **What the light client serves of it.** Run once with the pinned light spec and Kusama's spec on the patched smoldot
    (`67ad6c3`): the instantiation block's header and body arrive, but its state does not (`storage proof request:
    RemoteCouldntAnswer` from three peers). Headers come at about 175 ms each, so even a header walk of 81,000 blocks
    through it would take hours. Of the RPC endpoints, only the archive node keeps that state; the public endpoint
    answers `State already discarded` and has no body.
34. **The design.** The light client stays the source of truth for the live chain: the finalized head (GRANDPA,
    verified by smoldot), every read at it, every runtime call, every submission. Reads at blocks more than
    `light_client_depth` (default 128, below the 256 blocks peers keep) behind the finalized head go to `archive_rpc`,
    archive nodes' WebSocket JSON-RPC in order, the last one that answered first; a header is routed the same way once
    its number is known from its child. Each side falls back to the other. Nothing a source says is believed:
    `chain::archive` keeps a header only if its SCALE bytes hash to the hash asked for (hashes come from the light
    client's finalized head by parent hash, so a verified header is a block of the finalized chain), a value only if
    `state_getReadProof` proves it under that header's state root (a node left out is `Invalid`, never "absent"), a body
    only if it matches the extrinsics root. This is a proof, not a cross-check of two sources, so one archive node is
    enough for correctness (`REQ-RQ-7`, PLAN `DEC-5`: the RPC is never trusted for an outcome). A source that cannot be
    reached is unknown, the next is tried, and if none answers the block is a visible gap as before (`REQ-OB-3`); one
    that answers something that does not verify is logged as an error and the next is tried. Each source holds one
    long-lived connection (subxt's reconnecting client, exponential backoff up to 30 s, `archive_timeout_ms` per
    request): an archive node's connections are shared with every other client. A block's `Timestamp::Now` and
    `System::Events` are one proof.
35. **The start-up check** (after the genesis and code-hash checks; `AC-I4.1`, `REQ-IC-1`). `archive_rpc` must not be
    empty. Each source must answer the declared genesis at block 0 and the light client's finalized hash at its
    height (asked again for up to a minute while it lags), and serve proven state at `start_block`: the contract there
    with the declared code hash, and proven absent at its parent, which also proves `start_block` is the contract's
    instantiation. A source that disagrees, does not verify or lacks that state refuses the start (exit 1, logged as an
    error); one that cannot be reached is left out while another passes. `--check` stays offline.
36. **Tests** (`chain::archive`, `config`): against the archive node's answers at block 39,867,043, recorded read-only in
    `fixtures/archive-39867043.json`: the values verify; a flipped header byte, a changed `System::Events` value, a
    dropped proof node and a changed body are each refused; a source that is down, lies or lacks the state gives way to
    the next; the start-up check refuses a source with Kippu's "State already discarded" answer, another genesis,
    another finalized hash, a lie, a late `start_block`, a `start_block` hash that is not the finalized chain's, and no
    source. The live path (the patched smoldot, the
    WebSocket source, the start-up check against the archive node and the public endpoint) was run once by hand; CI
    has no network.

37. **The first-start walk is kept, in rungs** (review of PR #54). The follower no longer walks the whole backlog before
    reading a block. It reads a **rung** at a time (4,096 blocks, up to the next multiple of 4,096): reaching the
    rung's top from the finalized head by parent hash records an anchor there and at every multiple passed on the way
    (`observation_walk_anchors`, migration 0052). A walk that fails on an unavailable header keeps its anchors and
    returns "unavailable", not a gap, and the next step resumes from the lowest anchor; a header that does not verify
    is still a visible gap. After a restart a walk resumes from the anchors, and each later rung walks at most 4,096
    headers. The migration was unavoidable: nothing the endpoint stores held a mid-chain block (`final_heads` is read
    as "the newest row is the head" and carries a block time, and `observation_ranges` rows move the watermark or are
    gaps). It adds one append-only table, one hash per height, scoped to the endpoint's own networks (0049), granted
    to the Kreivo endpoint alone. `max_walk` still bounds the whole backlog.
38. **The start-up check is anchored.** `start_block`'s hash is the finalized chain's, reached by parent hash (the
    anchor above), and each source's `block_hash(start_block)` must equal it: a source with a chain of its own is
    refused, not believed. A first start walks for it before the check (the follower would walk it next anyway), and a
    walk that cannot finish refuses the start.
39. **Hygiene and limits of a source.** A source is named by scheme, host and port (a path, a query and userinfo can
    hold a key); no transport error text is kept, and a server's message is scrubbed of the URL's parts and cut at 160
    characters, because error text reaches gap reasons in the store. An answer is capped at `archive_max_response_bytes`
    (16 MiB by default; the client's own default is 50 MiB). Answers that do not verify and requests that fail are
    counted per source; the first of each and then every thousandth is logged, and the endpoint logs an error when the
    count of lies grows.
40. **Tests added.** Against the recorded real header JSON (`header_json`): `scale_header` gives the archive's bytes,
    which hash to the block's hash. Against a WebSocket server in the test (`soketto`, already in the tree): reads,
    refusals and lies, reconnect after a dropped connection and after the node returns, the unreachable source, scrubbed
    errors and the response cap. `either` and the routing (`is_old`, `routed`) as plain functions. A fake chain that
    fails the header of block N and counts the headers asked for: the walk keeps its anchors, a new follower resumes
    below the lowest anchor and asks for no header above it.

41. **Each block's events are decoded with its own runtime's metadata** (issue #102). The walk stopped at block 40,004,557
    (spec 134) because its events were decoded with the metadata subxt fetched at start-up (spec 136). Spec 136 widened
    `CommunityTracks`' track id from `u16` to `u32`. As a result, that block's `CommunityReferenda::Submitted` read
    two bytes of its proposal as track and found no variant 227. Every pass was a gap. The second half of the gap's reason
    was the fallback to the light client, whose peers keep no state that old (item 33). It was not a second fault. Now
    ([`chain::runtime`](../../services/kreivo-endpoint/src/chain/runtime.rs)):
    - `System::LastRuntimeUpgrade` is read with `Timestamp::Now` and `System::Events`, in the same proof from a history
      source, and decoded by hand (`Compact<u32>`, `String`). It names the runtime that executed the block.
    - For a code not yet met (by its proven hash, below), `:code` and `:heappages` are read, proven like any other value,
      **at the block's parent**. In the block that applies an upgrade, the block's own `:code` is already the next runtime. The code's
      embedded runtime version (spec name and version) must be the one named, or the block is a gap.
    - The metadata is `Metadata_metadata_at_version(15)`, run in smoldot's executor (already in the tree) over an
      **empty state**: every storage read is answered "absent". Kreivo's call reads state for constants
      (`System::Digest`, and it iterates `CommunityTracks::Tracks` for a referenda constant). Proving next keys from a
      history source is not something `chain::archive` does. Types are the code's whatever the state. The test checks
      that the resulting type registry is exactly spec 134's own. So **constants in it are not the chain's, and none
      is read**.
    - The result is kept by the hash of `:code`, not by spec version: a code swap that keeps the version
      (`set_code_without_checks`, `authorize_upgrade` without the version check) does not touch
      `System::LastRuntimeUpgrade`. That hash is **proven at every block**, in its parent's state, and nothing is carried
      on the word of a digest: a raw `set_storage` or `kill_storage` of `:code`, or a migration that writes it, deposits
      no `RuntimeEnvironmentUpdated`. Kreivo's state is version 1, so `:code`'s trie node holds BLAKE2b-256 of the code.
      A history source is asked for `:code ‖ 0x00` (asked for `:code` itself, a node also sends the 2 MB value), whose
      proof is the path to that node, about 800 bytes, and `chain::archive` reads the hash from the node against the
      verified state root (a value in the proof, inline or not, is hashed instead). The hash proven in a block's own
      state is its children's key, so the same key rides in each block's events proof: in a replay the next block needs
      no extra request. It is asked alone only for a block whose parent's events were not read that way (the first
      after a start, or after a read from the light client). The code itself (about 2 MB) is read only for a hash not
      met, and must hash to the proven one. The spec name and version are checked on every use; a known code under
      another runtime's name is `Invalid` at once, since reading the proven code again changes nothing. Nothing is
      seeded: the first block of a process reads and runs its code.
    - The light client answers values, not their hashes, so it cannot prove `:code`'s hash short of the whole code. The
      hash is read from `archive_rpc` only, and each block's events go there first at any age (the light client stays
      the fallback for the events, which then carry no hash). The header of the block is still read once per block, for
      its parent's hash and so its parent's state root; in a replay it is the one the walk's ancestry just verified,
      served from the verified-header cache, not asked again.
    - Decoding now happens after the read. A proven answer that does not decode is `Invalid` and no longer falls back to
      the other side.

    Still read with subxt's metadata: storage keys and the values read by field name (`System::Account`'s nonce,
    `Contracts::ContractInfoOf`, `Assets::Asset`). Their layouts are the same at 134 and 136. `ContractEmitted`,
    `ExtrinsicSuccess` and `ExtrinsicFailed` are the same shape at both too, so observations recorded before 40,004,557
    stand. Tests use block 40,004,557 as recorded (`fixtures/kreivo-40004557.json`), spec 134's code, and both
    metadata. Spec 136's metadata fails with variant 227. The walk decodes the block through spec 134's code read at the
    parent, never at the block. A parent whose code is another runtime is refused. The proof a node served for
    `:code ‖ 0x00` at 40,004,556 proves the hash of spec 134's code from the hashed-value leaf; an inline value and a
    value in the proof are hashed; a tampered leaf, a missing node or root, another trie, or no `:code` is refused. Another
    code under the same spec version is read again, and a full `:code` that is not the proven one is never run.

42. **The walk reads blocks concurrently** (`walk_concurrency`, 32 by default, 1 to 64). The replay was one round trip per
    header and one per events proof, so its speed was the archive node's latency. Now a step keeps up to
    `walk_concurrency` reads in flight and takes their answers in block order:
    - **Headers.** `chain::Descent` walks down by parent hash, as `ancestry` and the anchor walk did. Ahead of it, it asks
      a history source for the headers of the next blocks by number (`chain_getBlockHash`, then the header, kept only if
      its bytes hash to that hash). Block n's hint is taken only if it is exactly the header whose hash block n+1 names.
      Any other hint, or none, and that hash is asked for, as before. Hints are asked only for blocks older than
      `light_client_depth`; the live chain's headers stay the light client's.
    - **Events.** `Chain::events` is split in two. `read_events` is the proven read (`Timestamp::Now`, `System::Events`,
      `System::LastRuntimeUpgrade` and the `:code` probe, against the block's verified header) and keeps nothing.
      `decode_events` runs in block order: it remembers the proven `:code` hash for the block's children, tells the
      block's runtime from its parent's, reads a new runtime's code (one at a time) and decodes. So a window of reads
      that spans an upgrade asks no extra `:code` probe, and reads the new code once.
    - **Failures.** The follower records ranges as before. The first block whose read or decode fails stops the step
      there: the gap starts at that block, and the reads still in flight are dropped.
    - **Sources.** Each request is asked first of the next `archive_rpc` source in turn, so the reads are spread over
      every source; all are verified alike. A source whose last request failed rests for 30 s, tried after the others,
      so a source that is down does not hold up every few reads for its timeout.
    - **Memory.** At most `walk_concurrency` events proofs or headers are held. The metadata cache is unchanged.
    - **Tests.** The follower at concurrency 1 and 32 records the same ranges and observations, with reads that finish
      out of order and two lying hints, which are not taken. A read that fails inside a window is a gap at that block,
      with nothing after it recorded. In `chain::light`, a block and its child read out of order and decoded in order
      give what reading one at a time gives, with no extra probe; an upgrade inside a window is told from the parent's
      read.

**Runbook** (first start on Kreivo mainnet): `start_block = 39867043`, `first_seq = 0`, `archive_max_response_bytes` left at
its default or at least 8 MiB (the proof of a `:code` of about 2 MB is about 4 MB as hex; a lower value is refused at
`--check` and at start, because a source could never serve a new runtime and the walk would stall), `archive_rpc` with the
archive node first, `max_walk` above the blocks from `start_block` to the head (a smaller value records the backlog as a gap that never
fills; the walk itself is kept in rungs, item 37). The replay reads `walk_concurrency` blocks at once (item 42). One at a time, from a client about 95 ms from the
node, a block cost about 0.19 s (the proven key of item 41 rides in the same proof: under 1 KB). On 2026-11-06, a
replay of 3,000 blocks from there ran at about 44 blocks/s at 16, about 90 at 32 (the default) and about 166 at 64;
the node's round trip is still the limit, so it is faster close to the node. While it runs, nothing else in the loop
runs. `wss://` verifies with the system's roots (`rustls-platform-verifier`); the distroless runtime image carries
them. A failed start-up check names the source and why. `T-013-05` (zombienet) now needs `archive_rpc` too: a
zombienet node run as an archive, back to `start_block` and its parent.

## Outcomes rest on a recorded final head (issue #131)

A withdrawal stayed in `Accepted` because its redemption's outcome named a final head the endpoint had never
recorded. The follower and the prover wrote outcomes under the finalized head they read, and only the supply reader
recorded heads, once a pass. The core's `final_point()` found nothing and returned, before its deadline review.

43. **The head is recorded with what rests on it.** `observe::record_read` records the finalized head in
    `final_heads`, in the transaction that writes the outcomes under it, with its block time read from the chain (a
    rung's head is not among the blocks read, so it is one more proven read, made once a step and only when an
    outcome is written). The prover does the same for its inclusions and non-execution proofs. Another hash at that
    height rolls the transaction back: the follower's step is `Unavailable` with the `REQ-OB-2` reason, and the
    prover records nothing. `observe::record_head` is the one insert; the supply reader uses it too.
44. **The head has its supply.** The reserve check takes the latest final head at or below the watermark, which is
    the follower's own. A head recorded without supply readings there would make every evaluation incomplete and
    hold every asset (amendment 0028). So the follower and the prover take the head through `supply::ready_head`,
    which records it with its supply readings first, and `Supplies::record_at` no longer passes over a head that was
    recorded without them (as the EVM endpoint reads its prover's heads, PR #50 review M4).
45. **Earlier outcomes.** Each pass, once caught up and after the supply reader, `Follower::record_missing_heads`
    lists the final points that outcomes and non-execution proofs of the network name and `final_heads` lacks, highest
    first. Each is reached from the finalized head by parent hash (`Follower::anchor`), so the chain's finalized head is
    at or above it. The head is recorded, with the chain's block time, only when the chain has the hash the outcome
    names there; a hash that differs records nothing.
    - **Never the reserve check's point.** A backfilled head carries no supply readings, and the check takes the latest
      head at or below the watermark. So a point is recorded only below a head that has its readings and is at or below
      the watermark. Until there is one (the supply reader failing for a few passes), it waits.
    - **Bounded walks.** The walk runs inside the loop. A point more than `BACKFILL_WALK` (four rungs, 16,384 blocks) or
      `max_walk` below where its walk would start (the lowest anchor at or above it, else the finalized head) is not
      walked to. In production on 2026-11-13, the 14 old points (blocks 40,572,375 to 40,690,107) are about 200,000 to
      310,000 blocks down, above the newest anchor (40,561,680), so they stay unrecorded and are named, never walked
      every pass. Transfer 11's point, 40,883,094, is a walk of a few thousand blocks from the finalized head.
    - **Logged when it changes.** What a pass could not record comes back as findings; the loop logs them only when they
      differ from the last pass's.
    - The endpoint cannot read transfers (`KREIVO_ENDPOINT_SELECT`), so the backfill cannot tell which points a transfer
      waits on; the bound is what keeps the old ones cheap.
46. **Fail-closed while supply cannot be read.** The follower and the prover record their head through
    `supply::ready_head`. While the chain cannot give the head's block time, they write nothing: the follower's step is
    `Unavailable` and the prover records nothing, until the read works. A supply reading that fails is recorded as
    unknown, as before, and does not stop them.

**The core's side** (a final point that is not a recorded head goes to review past its deadline, `REQ-RV-1`) is a
separate change, deployed only after this one has backfilled: `deploy.sh` updates the core first, and a transfer whose
deadline has passed would go to review before its head is recorded.

## Limits stated plainly

- **History**: verified from `archive_rpc` (items 32 to 35). Its availability is the archive nodes': with one node, an
  outage leaves new blocks a visible gap until it is back (at once, not after `light_client_depth`: a block's runtime is
  told from a hash only a history source proves, item 41), and a restart refuses to start while no source passes the
  check. The reads at the head that decode events (the supply check's time, the prover's) need it too, so an archive
  that is down, or behind the head, makes them unknown. A second archive node is an owner decision, and so is a
  light-client fallback for the hash, which would read the whole `:code` (about 2 MB) at every block of an outage.
- **The replay reads up to `walk_concurrency` blocks at once** (item 42). Its speed is now bounded by the archive
  node's throughput and the in-order decoding, not by the node's latency.
- **Runtime upgrades**: events are decoded with the metadata of the block's own runtime (item 41). The first block of
  each code not yet met reads and runs it (about 2 MB) once per process; every other block proves only its code's
  hash.
- **The light-client code path is compiled in CI but exercised only by `T-013-05`** (zombienet).
