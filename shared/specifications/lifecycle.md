# Domain lifecycle

A **claim** is one owner's request to use one hostname. It has a random ID that never changes and is never reused.

## States

| State | Meaning | Resolves |
| --- | --- | --- |
| `provisioning` | Creating the domain on Cloud | No |
| `pre_verifying` | Zero downtime only. Waiting for the customer's ownership and certificate records | No |
| `pre_verified` | Zero downtime only. Verified, and ready for the customer to switch their DNS | Yes |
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

Dispatch `DomainNeedsOperator` when a write changes `operator_error` to a value that isn't null and differs from the one stored. Decide this under the row lock. Recording the same error again dispatches nothing. An error that was cleared and comes back is a new one. The event is for the operator, and it changes neither the state nor whether the claim resolves. If the same write announces other events, this one comes last.

## Options

An owner chooses these when they add a hostname. They never change afterwards: remove the claim and add it again to change them.

| Option | Values | Default |
| --- | --- | --- |
| `zero_downtime` | Whether Cloud verifies the domain before the customer switches their DNS | `false` |
| `cloudflare` | `none`, `dns` (Cloudflare hosts the DNS) or `proxy` (and proxies the hostname) | `none` |
| `www_redirect` | None, `root_to_www` or `www_to_root` | None |
| `wildcard` | Whether the claim also covers the subdomains of its hostname | `false` |

A claim **covers** its hostname, `www.` before its hostname if it has a `www_redirect`, and every subdomain if it's a `wildcard`.

A hostname that starts with `www.` can't have a `www_redirect`. That, and a `www.` name that would be too long, is an invalid hostname.

A claim may not cover a reserved hostname. A `www_redirect` is refused if the `www.` name is reserved. A `wildcard` is refused if any reserved hostname or pattern is below its hostname, such as `app.example.com` or `*.eu.example.com` below `example.com`.

## Settings

The environment ID comes from `LARAVEL_CLOUD_ENVIRONMENT_ID`, or from `LARAVEL_CLOUD_ENV_UUID` if the first is missing. An ID set in code or in `LARAVEL_CLOUD_ENVIRONMENT_ID` always wins. An empty or whitespace-only token or environment ID counts as missing.

An error about missing settings names only the ones that are missing: `LARAVEL_CLOUD_API_TOKEN`, `LARAVEL_CLOUD_ENVIRONMENT_ID`, or both.

## Status command

`cloud-domains:status` shows the settings, the result of a request to Cloud, the number of claims in each state and the recorded operator errors.

If both settings are present, it lists the environment's domains once. This tests the token and the environment ID, but not the permission to create, edit or delete domains. It changes no claim and dispatches no event.

| Answer | Shown as | Exit |
| --- | --- | --- |
| The list | `Connected` | |
| An operator problem | The explanation of its operator error | Error |
| No clear answer, such as a timeout, 429 or 5xx | `No answer. Try again later.` | |
| Not sent, because a setting is missing | `Not checked` | Error |

It also exits with an error if any claim has an operator error.

## Prune command

`cloud-domains:prune` removes the claims that are in `needs_attention`, were never active (`activated_at` is null) and last changed at least `--days` days ago (`updated_at` is at or before that moment), 7 by default. `--days` is a whole number from 1 to 3650. Recheck all three conditions under the row lock before each removal, because the customer may have retried setup. Each removal then follows the normal steps under Removing. The command prints how many claims it removed, and is never scheduled by the package.

## Claiming

1. Normalize and validate the hostname.
2. If another owner has a claim for it, fail with `hostname_unavailable`. Never say who.
3. If this owner already has a claim for it, return that claim. If that claim is being removed, fail with `hostname_unavailable` until the cleanup ends.
4. If another claim overlaps, fail with `hostname_unavailable`. These overlap:
   - The `www.` name of either claim is the hostname of the other, whoever owns them. Cloud can't connect one name twice.
   - The hostname of either claim is below the hostname of the other, that other claim is a `wildcard`, and the owners differ. An owner may add a hostname below their own wildcard.
5. Otherwise create a claim in `provisioning` with its options, and queue its creation on Cloud.

Adding a hostname that the owner already has returns the claim as it is, even if the options differ.

A unique index can't see an overlap, so steps 2 to 5 run in one transaction that first locks a row in `cloud_domain_locks`. Every add uses the same row, named `add`, so that adds take turns. A lock for each group of hostnames isn't enough: the reads below also lock the gaps between rows on MySQL and MariaDB, so unrelated adds could deadlock. Create or update the row with one upsert, which locks it either way. Inserting it only if it's missing takes a weaker lock on some databases, and two transactions that then want the stronger one deadlock. Read the other claims with a locking read, because a database may otherwise answer from a snapshot that is older than the lock.

The search below a `wildcard` can't use a range of the index, so MySQL and MariaDB lock every entry that it reads. Search for the IDs only, with a shared lock: the index on the hostname has everything this needs, so the rows themselves stay free. Then read the claims that were found by ID, with a shared lock too. Otherwise, checks and removals of every other claim wait until the add commits. MariaDB still locks the rows when it repeats a prepared statement, which a driver that keeps its statements does.

The first owner to add a hostname holds it until they remove it. We don't check who owns a hostname. Cloud checks that it points to the application, which doesn't show which tenant it belongs to.

## Provider statuses

Read `hostname_status`, `ssl_status` and `origin_status` in this order:

1. All three are `verified`: `active`.
2. Any is `failed` or `disabled`: `needs_attention` with `setup_failed`.
3. Hostname and origin are `verified`: `pending_tls`.
4. Anything else, including values we do not know: `pending_dns`.

Cloud reports separate statuses for the `www.` name and the wildcard. Combine each of the three statuses into one before applying the rules: `failed` or `disabled` if any name has it, else the first that isn't `verified`, else `verified`. The order is hostname, `www.`, wildcard. A name that the claim asked for but the response lacks has no status, which is not `verified`.

### Zero downtime

A `zero_downtime` claim goes from `provisioning` to `pre_verifying`. There and in `pre_verified`, these rules replace the ones above:

1. All three are `verified`: `active`.
2. Any is `failed` or `disabled`: `needs_attention` with `setup_failed`.
3. In `pre_verifying`, the domain's `stage` is `origin` and the certificate status is `verified`: `pre_verified`. Dispatch `DomainPreVerified`.
4. Anything else: no change of state.

The hostname status may still be pending in `pre_verified`, because Cloud confirms the ownership of a proxied hostname only after the switch.

A `pre_verified` claim resolves. Requests reach the application as soon as the customer's DNS changes, before the next check could see it. This is safe, because the customer has proven that they control the hostname.

While a claim is `pre_verifying`, leave the origin records out of its DNS records, so that nobody switches too early. Leave them out too if it moves from there to `needs_attention`. Store them when it becomes `pre_verified` or `active`.

`DomainDeactivated` is only for claims that were `active`, so a `pre_verified` claim that fails or is removed doesn't dispatch it.

### Which request tells the status

The list has only the statuses of the hostname itself. Get a claim's domain by ID too if the claim is `pre_verifying`, has a `www_redirect` or is a `wildcard`. Do this after the list, and only if the list has the domain. If that request answers 404, try again later: the list and the lookup disagree, so nothing is confirmed.

### A domain that is gone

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

Return a domain only when a claim is `active` or `pre_verified`, it matches the normalized request host, and its owner exists. Read only the local database, with one query for the host and the host without its first label. Take the first match:

1. The claim's hostname is the request host.
2. The request host is the claim's hostname with `www.` before it, and the claim has a `www_redirect`.
3. The request host is one label below the claim's hostname, and the claim is a `wildcard`. A wildcard certificate doesn't cover deeper names.

If the owner of the first match is gone, return nothing. Never fall back to the next match, because it may belong to somebody else.

A `*.laravel.cloud` host can never be claimed, so return nothing for it without a query. The host of `APP_URL` and the hostnames that the application reserves itself still need the query, because a customer may have connected one before it was reserved.

The middleware makes the result available to the rest of the request, including when there is none. It never blocks a request by itself.

## Rules for jobs

- Before every write, lock the row and check that the claim still exists, in the state and attempt the job started from. If not, stop: another worker or a removal got there first.
- Decide under that lock whether a loss of readiness is new. If the claim is already `not_ready`, save the result without dispatching `DomainNeedsAttention` again. A concurrent change in readiness never blocks a write, so a confirmed deletion always stops resolution.
- Overlapping polls can finish out of order. In rare cases a delayed poll saves an outdated readiness status or repeats an alert. The claim keeps resolving, and the next daily check corrects the status.
- Never hold a database transaction open during a network request.
- If the configured environment ID differs from the claim's, send nothing and set `operator_error` to `environment_mismatch`.
- Dispatch events after the write commits, once per change.

## Background work

Checks run from delayed jobs, so that an idle application needs no frequent scheduled task.

- When a write sets `next_check_at`, queue a **wake** once the write commits, unless the wake would run more than 15 minutes (900 seconds) from now. That is the longest delay that some queues accept. This includes adding a claim, asking for a check and removing.
- A wake runs one second after the first whole minute that is at or after `next_check_at` and later than now. The extra second keeps a queue that rounds delays from running it early.
- Wakes for the same minute are one job. Its unique ID is that minute, and its lock outlasts the longest delay.
- A wake queues the checks that are due, exactly as the sync does. If any were due, it also queues the wake of the next minute, which recovers a job that was lost or skipped. If none were due, it stops, so nothing runs while no claim needs a check soon.
- A queue connection that ignores delays runs a wake at once. It finds nothing due and stops.

`cloud-domains:sync` runs hourly. It picks up every check that got no wake, and recovers lost wakes.

## Timing

| Work | Interval |
| --- | --- |
| `pending_dns`, `pending_tls`, `pre_verifying`, `pre_verified`, in the first 15 minutes after the attempt's create was sent | The start of the next minute |
| `pending_dns`, `pending_tls`, `pre_verifying`, `pre_verified`, after that | 5 minutes |
| `provisioning`, `removing`, or after a failed request | 5 minutes |
| `active` | 23 hours and 55 minutes |
| `needs_attention` | Only when asked |
| After an operator error | 55 minutes |
| `retry_limited` create | 1 minute, for 5 minutes in total |

A check that got a wake runs at the start of the first minute after its interval ends. A check that got none runs at the next hourly sync.

The two longest intervals end 5 minutes before a full hour. A job runs a little later than the sync that queued it, so a check due a full hour later would miss the next sync and wait for the one after it.

## Tested by each package, not by scenarios

- Several owners adding the same hostname at the same time.
- Adding a wildcard inside a transaction doesn't block a change to an unrelated claim.
- Adding inside a transaction that started before another owner added a wildcard above the hostname.
- Owners of two types with the same key, for the same hostname and for a hostname below a wildcard.
- One owner adding a wildcard while another adds a hostname below it. Exactly one succeeds. The same for a `www_redirect` and its `www.` name.
- Each kind of overlap, in both orders, and an owner adding a hostname below their own wildcard.
- Resolving: an exact hostname wins over a wildcard, also when its owner is gone. A name two labels below a wildcard doesn't resolve.
- A wildcard above a reserved hostname, and a `www_redirect` whose `www.` name is reserved.
- Removal while a create request is in flight.
- Overlapping polls reporting the same loss of readiness dispatch only one `DomainNeedsAttention`.
- A list that ends on page 100 succeeds. A list with another page after that reports an operator error.
- If a delete returns 404 and the confirmation list exceeds 100 pages, keep the claim in `removing` with `pagination_limit_exceeded`. The hostname remains taken.
- A stale job for a claim whose hostname now belongs to a new claim.
- The environment ID's fallback, and which missing settings an error names.
- Each answer in the status command's table.
- Pruning: each condition on its own, and a claim that was retried after it was selected.
- Resolving a `*.laravel.cloud` host sends no query. A domain that connected before its hostname became the host of `APP_URL`, or was reserved, still resolves.
- The middleware, with and without a domain.
- Wakes for the same minute are queued once, and a wake with nothing due queues nothing.
