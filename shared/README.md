# Shared specifications

The PHP, Go and Rust packages behave the same way because their test suites read the files in this folder. Nothing here is needed at run time.

| Path | Contents |
| --- | --- |
| `specifications/lifecycle.md` | States, transitions, events and timing |
| `specifications/cloud-api.md` | The Laravel Cloud requests we send and how we handle each response |
| `specifications/schema.md` | The database table |
| `fixtures/hostnames.json` | Hostnames to accept, normalize or reject |
| `fixtures/options.json` | The request each option sends, the options to refuse, which claims overlap, and which claim a host resolves to |
| `fixtures/statuses.json` | Provider statuses and the state each one leads to |
| `fixtures/dns-records.json` | Provider DNS records and the list shown to customers |
| `fixtures/errors.json` | Error responses and the action each one leads to |
| `fixtures/scenarios.json` | Whole flows, step by step |
| `fixtures/cloud/` | Example API responses that match the public OpenAPI specification |

To change behavior, change these files first, then each package.

## Running scenarios

Each scenario starts with an empty database, a fixed clock and no Cloud responses. Its `steps` run in order:

| Step | Meaning |
| --- | --- |
| `add` | An owner adds a hostname. The job this queues runs in the next step that runs jobs. `as` names the claim for later steps. `options` are the domain's options, without the defaults. `error` is the expected error code |
| `cloud` | Queue responses, by operation: `create`, `list`, `get`, `verify`, `delete`. A value is a file in `fixtures/cloud/`, a status code, or `timeout`. A second value for the same operation answers the next request. A request with no queued response fails the test |
| `sync` | Run the scheduled sync and every job it dispatches |
| `work` | Run the queued jobs whose delay has passed, without the scheduled sync |
| `verify` / `remove` | Call that method on the claim, and run the jobs it dispatches |
| `orphan` | Delete the claim's owner without removing its domains |
| `environment` | Change the configured Cloud environment ID |
| `travel` | Move the clock forward by this many minutes |
| `expect` | Check claims, resolution, and the events and requests since the last `expect` |

In `expect`, a claim that is `null` no longer exists. `records` lists the purposes of a claim's DNS records in order. `keys` counts the distinct idempotency keys sent since the scenario began.
