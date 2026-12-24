# Laravel Cloud requests

Reference: https://laravel.com/cloud/docs/api/introduction

## Token

Create a token limited to one environment with these permissions: `environment.view`, `environment_domain.create`, `environment_domain.edit`, `environment_domain.delete`. Do not use a full-access token, and do not grant access to environment variables.

## Create

```json
{
  "name": "portal.example.com",
  "www_redirect": null,
  "wildcard_enabled": false,
  "allow_downtime": true,
  "cloudflare_strategy": "none",
  "verification_method": "real_time"
}
```

Send every field. The example is a claim without options. They change it like this:

| Option | Fields |
| --- | --- |
| `zero_downtime` | `allow_downtime: false` and `verification_method: pre_verification` |
| `cloudflare` | `cloudflare_strategy`: `none`, `dns`, or `dns_proxy` for `proxy` |
| `www_redirect` | `www_redirect`, with the same value |
| `wildcard` | `wildcard_enabled: true` |

`real_time` and `allow_downtime: true` belong together: Cloud then needs no step besides the customer's origin record. `none` gives an A record, which works for apex domains and with every DNS provider.

Send `Idempotency-Key: <claim ID>-<attempt>`. Repeating a request with the same key within 24 hours is safe. A new attempt starts only after the previous Cloud domain was deleted.

## Read

List the environment's domains and follow `links.next` until it is empty. Listing also returns domains this package did not create. Ignore them.

If page 100 still has a next page, discard the incomplete list and report `pagination_limit_exceeded`. Never infer that a domain is missing from a partial list.

If a claim's domain is not in the list, get it by ID before deciding it is missing, because pages can shift between requests.

## Verify

Cloud checks domains by itself. Send `POST /domains/{domain}/verify` only when a customer asks for a check. Its response has the current DNS records.

## DNS records

Show the records Cloud returned, never a guess. Give each one a purpose: `ownership`, `certificate` or `origin`. If both `origin` and `origin_cname` are present, show the A record only. Skip records with an empty name or value.

The `www` and `wildcard` objects of a domain have records of their own. Show the records of the hostname first, then those of `www`, then those of the wildcard. Leave out the records of a name that the claim didn't ask for. If a record has the same type, name and value as an earlier one, show only the earlier one. If a response has no records for the hostname itself, keep the ones that are stored.

## Errors

`fixtures/errors.json` lists every case. The actions are:

| Action | Meaning |
| --- | --- |
| `retry` | Try again after `Retry-After`, or at the next interval |
| `retry_limited` | Try again briefly, then set `hostname_unavailable`. A recently deleted hostname may not be available yet |
| `find` | Our create succeeded but its response is lost. Take the ID from the list by exact name |
| `confirm_missing` | List the environment. If that works and the domain is absent, it is gone. If not, treat it as `operator` |
| `operator` | Keep the state, set `operator_error`, and try again later |
| `ignore` | Do nothing. The next sync reads the status |

Decide by status code and by which field failed, never by message text. Treat every 2xx as success. Never store or log response bodies, tokens or challenge values.
