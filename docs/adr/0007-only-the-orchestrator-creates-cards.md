# Only the orchestrator creates cards

Status: accepted
Date: 2026-11-29

## Context

Letting the user type cards straight onto the board bypassed triage and the orchestrator's knowledge of the project.

## Decision

The user talks to the orchestrator in its chat; the orchestrator decides which cards exist (board_add). The board only shows the work.

## Consequences

One place where requests enter; the orchestrator can merge, split or answer a request without a card.
