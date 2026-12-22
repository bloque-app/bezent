<!--
Copyright (c) 2026 Pagos Cube LLC
SPDX-License-Identifier: CC-BY-4.0
-->

# Governance

bezent is developed in the open and maintained by Bloque. This document says who decides what, and how that can
change.

## Roles

| Role | Who | Decides |
|---|---|---|
| **Contributor** | Anyone who opens an issue, a discussion or a pull request | Nothing alone; proposes |
| **Maintainer** | Listed in `CODEOWNERS`. Today, members of Bloque's bezent team | Merges pull requests; rules on plan changes (`PLAN.md`, `DEC-*`, features); triages issues; cuts releases |
| **Spec owner** | One maintainer, named in `CODEOWNERS` for `SPEC.md` and `amendments/` | Rules on amendments to `SPEC.md` and closes open questions (`OQ-*`). Where documents name a ruling by @pandres95, this is the role they mean; today it is him |
| **Upstream maintainers** | The maintainers of Kreivo and of the other projects bezent builds on | Their own projects. bezent proposes; they decide |

## How decisions are made

- **Code and documentation.** A pull request into `develop` is merged when CI passes. `develop` is promoted to
  `main` by a pull request that the code owners approve; that is where review by hand happens. Maintainers work by
  lazy consensus: a change that nobody objects to within a reasonable review window may be merged. An objection must
  give a reason that can be acted on.
- **Plan changes.** A change to `PLAN.md` or to a decision `DEC-*` needs a maintainer's approval and must not
  contradict `SPEC.md`.
- **Spec changes.** Only through an amendment (`CONTRIBUTING.md`), ruled by the spec owner. The ruling and its reasons
  are recorded in the amendment itself, so that the record of why the spec says what it says is public.
- **Guardrails.** The guardrails in `CLAUDE.md` and the non-goals in `SPEC.md` change only by amendment. A proposal
  that needs to break one, for example an administrative path that moves value, is declined.
- **Disputes.** If contributors and maintainers disagree, the maintainers decide. If maintainers disagree, the spec
  owner decides.

## Becoming a maintainer

A contributor who has made sustained, high-quality contributions, and reviewed others', can be proposed as a
maintainer by an existing maintainer. The maintainers decide by consensus. Maintainers who have been inactive for six
months may be moved to emeritus status.

## Contributions

Contributions are accepted under the Developer Certificate of Origin (`CONTRIBUTING.md`, "Sign-off"): inbound licence
equals outbound licence, and there is no contributor licence agreement. The copyright in each contribution stays with
its author; the project's own code is held by Pagos Cube LLC, Bloque's operating company.

## Deployment

Bloque operates its own deployment of bezent from this repository's code, pinned by commit. The deployment
definitions (infrastructure, key custody configuration, environment configuration) are Bloque's and are not part of
this repository. Nothing private is built into a public image.

## Releases

Maintainers cut releases from `main`. A release passes the end-to-end suite (`.github/workflows/e2e-zombienet.yml`)
and has every runbook exercised (`PLAN.md`, `M-4`); its notes name the licence of each artefact
(`docs/oss/LICENSING.md`).

## Trademarks

"bezent" and "Bloque" are names used by Pagos Cube LLC (Bloque). The open-source licences cover the code and the
documents. They do not grant the right to use those names to endorse or promote a derived product. A fork should use a
different name. The IP and trademark position of "bezent" was signed off by David Barinas (@S0c5), for Pagos Cube
LLC, on 2026-10-17.

## Changes to this document

This document changes by pull request, approved by the spec owner.
