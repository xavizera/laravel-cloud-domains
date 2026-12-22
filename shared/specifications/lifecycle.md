# Domain lifecycle

A **claim** is one owner's request to use one hostname. It has a random ID that never changes and is never reused.

## States

| State | Meaning | Resolves |
| --- | --- | --- |
| `awaiting_ownership` | Waiting for our TXT record | No |
| `provisioning` | Ownership proven, creating the domain on Cloud | No |
| `pending_dns` | Waiting for the customer's origin record | No |
| `pending_tls` | DNS is correct, waiting for the certificate | No |
| `active` | Ready to serve | Yes |
| `needs_attention` | Setup failed before the domain became active | No |
| `removing` | Disabled, cleaning up on Cloud | No |

A removed or expired claim is deleted from the table.

A claim may also have a `reason` that the customer can act on:

| Reason | Meaning |
| --- | --- |
| `hostname_unavailable` | Another owner has proven this hostname, or Cloud refused it |
| `setup_failed` | Cloud stopped trying to connect the domain |
| `not_ready` | An active domain is no longer fully verified, or is missing from Cloud |

Problems only the operator can fix, such as an invalid token, are kept separately as `operator_error` and are never shown to customers:

| Operator error | Meaning |
| --- | --- |
| `unauthorized` | Cloud answered 401 or 403 |
| `environment_unavailable` | The token cannot reach the environment (404) |
| `environment_mismatch` | The claim belongs to another environment than the configured one |
| `request_rejected` | Cloud rejected the request for any other reason |
| `create_unconfirmed` | Cloud has the hostname, but we cannot tell whether we created it |

## Claiming

1. Normalize and validate the hostname.
2. If another owner has proven it, fail with `hostname_unavailable`. Never say who.
3. If this owner already has a claim for it, return that claim. If that claim is being removed, fail with `hostname_unavailable` until the cleanup ends.
4. Otherwise create a claim in `awaiting_ownership` with a new random token. Unproven claims do not reserve the hostname, so several owners may have one.

## Proving ownership

The customer publishes a TXT record at `_tenant-verify.<hostname>` with the claim's token. Any one matching TXT value is enough.

Ask the domain's own nameservers first. Other resolvers may remember for 30 minutes or more that the record doesn't exist, so a customer who adds it after our first check would have to wait. Use TCP, because forged UDP answers could fake a proof, and contact only public addresses, because customers choose their nameservers. If that gives no value, ask the system's resolver, which also follows a CNAME.

An A or CNAME record is never proof.

When the token matches, set `proven_hostname` in the same write that changes the state. Its unique index decides races. The winner moves to `provisioning` and `OwnershipVerified` is dispatched. The loser stays in `awaiting_ownership` with `hostname_unavailable`.

Unproven claims expire 48 hours after they were made.

## Provider statuses

Read `hostname_status`, `ssl_status` and `origin_status` in this order:

1. All three are `verified`: `active`.
2. Any is `failed` or `disabled`: `needs_attention` with `setup_failed`.
3. Hostname and origin are `verified`: `pending_tls`.
4. Anything else, including values we do not know: `pending_dns`.

A domain that is confirmed missing counts as `failed`.

Once active, a claim stays active. If rule 1 stops matching, set `not_ready` and dispatch `DomainNeedsAttention` once. Clear the reason when all three are `verified` again. Losing readiness does not change who owns the hostname, so it keeps resolving.

## Retrying a failed setup

We do not rely on a failed Cloud domain recovering. When the customer asks for a new check on a `setup_failed` claim, delete the Cloud domain, then create it again with a new idempotency key. Ownership stays proven. Never do this automatically: it would repeat forever for a customer who left.

A `hostname_unavailable` claim that owns the hostname tries the create again.

## Removing

1. Move to `removing`. The hostname stops resolving when this commits. Dispatch `DomainDeactivated` if it was active.
2. If nothing can exist on Cloud, because no create was sent or Cloud rejected it, skip to step 5.
3. If a create was sent but its result is unknown, resolve it as described below.
4. Delete the Cloud domain by ID. Never find it by hostname.
5. Once Cloud confirms, delete the claim and dispatch `DomainRemoved`.

Until step 5 a proven hostname stays taken.

## Creates with an unknown result

A create that timed out, or got a 5xx, may have succeeded. `create_sent_at` records the first such request of the attempt. A request that Cloud rejects outright leaves `create_sent_at` as it was before that request, and a refused hostname clears it.

- Within 24 hours, repeat the request with the same key. It returns the original domain if there is one.
- After 24 hours the key is no longer safe. List the environment and look for the hostname. If it is absent, nothing was created: start a new attempt, or finish the removal. If it is present, we cannot tell whose it is: set `operator_error` to `create_unconfirmed` and change nothing.

## Resolving

Return a domain only when a claim is `active`, its `proven_hostname` equals the normalized request host, and its owner exists. Read only the local database.

## Rules for jobs

- Before every write, lock the row and check that the claim still exists, in the state and attempt the job started from. If not, stop: another worker or a removal got there first.
- Never hold a database transaction open during a network request.
- If the configured environment ID differs from the claim's, send nothing and set `operator_error` to `environment_mismatch`.
- Dispatch events after the write commits, once per change.

## Timing

| Work | Interval |
| --- | --- |
| `awaiting_ownership`, `provisioning`, `pending_dns`, `pending_tls`, `removing` | 5 minutes |
| `active` | 24 hours |
| `needs_attention` | Only when asked |
| After an operator error | 60 minutes |
| `retry_limited` create | 1 minute, for 5 minutes in total |

## Tested by each package, not by scenarios

- Two workers proving the same hostname at the same time.
- Removal while a create request is in flight.
- A stale job for a claim whose hostname now belongs to a new claim.
