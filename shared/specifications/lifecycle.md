# Domain lifecycle

A **claim** is one owner's request to use one hostname. It has a random ID that never changes and is never reused.

## States

| State | Meaning | Resolves |
| --- | --- | --- |
| `provisioning` | Creating the domain on Cloud | No |
| `pending_dns` | Waiting for the customer's origin record | No |
| `pending_tls` | DNS is correct, waiting for the certificate | No |
| `active` | Ready to serve | Yes |
| `needs_attention` | Setup failed, or Cloud confirmed that an active domain is gone | No |
| `removing` | Disabled, cleaning up on Cloud | No |

A removed claim is deleted from the table.

A claim may also have a `reason` that the customer can act on:

| Reason | Meaning |
| --- | --- |
| `hostname_unavailable` | Cloud refused the hostname, usually because it is connected elsewhere |
| `setup_failed` | Cloud stopped trying to connect the domain, or no longer has it |
| `not_ready` | An active domain is no longer fully verified |

Problems only the operator can fix, such as an invalid token, are kept separately as `operator_error` and are never shown to customers:

| Operator error | Meaning |
| --- | --- |
| `unauthorized` | Cloud answered 401 or 403 |
| `environment_unavailable` | The token cannot reach the environment (404) |
| `environment_mismatch` | The claim belongs to another environment than the configured one |
| `request_rejected` | Cloud rejected the request for any other reason |
| `pagination_limit_exceeded` | The environment's domain list exceeded the package's 100-page limit |
| `create_unconfirmed` | Cloud has the hostname, but we cannot tell whether we created it |

An empty or whitespace-only token or environment ID counts as missing. `cloud-domains:status` reports missing settings and recorded operator errors. It exits with an error if either setting is missing, even when there are no claims, or if any claim has an operator error. It doesn't call Cloud.

## Claiming

1. Normalize and validate the hostname.
2. If another owner has a claim for it, fail with `hostname_unavailable`. Never say who.
3. If this owner already has a claim for it, return that claim. If that claim is being removed, fail with `hostname_unavailable` until the cleanup ends.
4. Otherwise create a claim in `provisioning`, and queue its creation on Cloud. A unique index on the hostname decides races.

The first owner to add a hostname holds it until they remove it. We don't check who owns a hostname. Cloud checks that it points to the application, which doesn't show which tenant it belongs to.

## Provider statuses

Read `hostname_status`, `ssl_status` and `origin_status` in this order:

1. All three are `verified`: `active`.
2. Any is `failed` or `disabled`: `needs_attention` with `setup_failed`.
3. Hostname and origin are `verified`: `pending_tls`.
4. Anything else, including values we do not know: `pending_dns`.

A domain that is confirmed gone has no statuses: set all three to null, and move the claim to `needs_attention` with `setup_failed`. Never store a status that Cloud didn't return.

### After a claim is active

A claim leaves `active` only when it is removed, or when Cloud confirms that its domain is gone. What we do depends on what Cloud told us:

| What happened | Examples | Result |
| --- | --- | --- |
| Cloud gave no answer about the domain | A timeout, a 429 or 5xx, a refused token, or a domain that is absent from the list but whose own lookup fails | Keep the status and reason we have. Set `operator_error` if the operator has to act. Keep resolving, and try again later |
| Cloud answered that the domain is not ready | Rule 1 no longer matches, including for values we do not know | Set `not_ready`, stay `active` and keep resolving |
| Cloud confirmed that the domain is gone | Absent from a complete list, and its own lookup answers 404 | Move to `needs_attention` with `setup_failed`, and stop resolving |

Dispatch `DomainNeedsAttention` once, when `not_ready` is set. Clear the reason only when all three statuses are `verified` again. When the domain is gone, dispatch `DomainDeactivated` and then `DomainNeedsAttention`.

The owner keeps the hostname in every case, so nobody else can add it until the claim is removed. A domain that is gone never comes back by itself: the customer asks for a new check, which creates it again as described below.

## Retrying a failed setup

We do not rely on a failed Cloud domain recovering. When the customer asks for a new check on a `setup_failed` claim, delete the Cloud domain, then create it again with a new idempotency key. Never do this automatically: it would repeat forever for a customer who left.

A `hostname_unavailable` claim tries the create again.

## Removing

1. Move to `removing`. The hostname stops resolving when this commits. Dispatch `DomainDeactivated` if it was active.
2. If nothing can exist on Cloud, because no create was sent or Cloud rejected it, skip to step 5.
3. If a create was sent but its result is unknown, resolve it as described below.
4. Delete the Cloud domain by ID. Never find it by hostname.
5. Once Cloud confirms, delete the claim and dispatch `DomainRemoved`.

Until step 5 the hostname stays taken.

## Creates with an unknown result

A create that timed out, or got a 5xx, may have succeeded. `create_sent_at` records the first such request of the attempt. A request that Cloud rejects outright leaves `create_sent_at` as it was before that request, and a refused hostname clears it.

- Within 24 hours, repeat the request with the same key. It returns the original domain if there is one.
- After 24 hours the key is no longer safe. List the environment and look for the hostname. If it is absent, nothing was created: start a new attempt, or finish the removal. If it is present, we cannot tell whose it is: set `operator_error` to `create_unconfirmed` and change nothing.

## Resolving

Return a domain only when a claim is `active`, its `hostname` equals the normalized request host, and its owner exists. Read only the local database.

## Rules for jobs

- Before every write, lock the row and check that the claim still exists, in the state and attempt the job started from. If not, stop: another worker or a removal got there first.
- Decide under that lock whether a loss of readiness is new. If the claim is already `not_ready`, save the result without dispatching `DomainNeedsAttention` again. A concurrent change in readiness never blocks a write, so a confirmed deletion always stops resolution.
- Overlapping polls can finish out of order. In rare cases a delayed poll saves an outdated readiness status or repeats an alert. The claim keeps resolving, and the next daily check corrects the status.
- Never hold a database transaction open during a network request.
- If the configured environment ID differs from the claim's, send nothing and set `operator_error` to `environment_mismatch`.
- Dispatch events after the write commits, once per change.

## Timing

| Work | Interval |
| --- | --- |
| `pending_dns`, `pending_tls`, in the first 15 minutes after the attempt's create was sent | The next sync, so about 1 minute |
| `pending_dns`, `pending_tls`, after that | 5 minutes |
| `provisioning`, `removing`, or after a failed request | 5 minutes |
| `active` | 24 hours |
| `needs_attention` | Only when asked |
| After an operator error | 60 minutes |
| `retry_limited` create | 1 minute, for 5 minutes in total |

## Tested by each package, not by scenarios

- Several owners adding the same hostname at the same time.
- Removal while a create request is in flight.
- Overlapping polls reporting the same loss of readiness dispatch only one `DomainNeedsAttention`.
- A list that ends on page 100 succeeds. A list with another page after that reports an operator error.
- If a delete returns 404 and the confirmation list exceeds 100 pages, keep the claim in `removing` with `pagination_limit_exceeded`. The hostname remains taken.
- A stale job for a claim whose hostname now belongs to a new claim.
