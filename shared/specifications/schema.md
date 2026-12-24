# Table: `cloud_domains`

| Column | Type | Notes |
| --- | --- | --- |
| `id` | UUID | The claim ID. Primary key |
| `owner_type`, `owner_id` | string, key type of the app | Indexed together |
| `hostname` | string(253) | Normalized. Unique. Used to resolve |
| `zero_downtime` | boolean | Default false. This and the next three are the options in `lifecycle.md` |
| `cloudflare` | string | `none`, `dns` or `proxy`. Default `none` |
| `www_redirect` | string, nullable | `root_to_www` or `www_to_root` |
| `wildcard` | boolean | Default false |
| `state` | string | See `lifecycle.md` |
| `reason` | string, nullable | For the customer |
| `operator_error` | string, nullable | For the operator |
| `environment_id` | string | Cloud environment at claim time |
| `cloud_id` | string, nullable | Cloud domain ID |
| `attempt` | integer | Starts at 1. Part of the idempotency key |
| `create_sent_at` | timestamp, nullable | Set before the first create request of an attempt |
| `create_refused_at` | timestamp, nullable | When Cloud first refused the hostname. Limits `retry_limited` |
| `hostname_status`, `ssl_status`, `origin_status` | string, nullable | As Cloud returned them. Null before the first answer, and once Cloud confirms that the domain is gone |
| `dns_records` | JSON, nullable | Normalized list |
| `activated_at`, `checked_at` | timestamp, nullable | |
| `next_check_at` | timestamp, nullable | Indexed |
| `created_at`, `updated_at` | timestamp | |

A second migration adds the four options, so that applications can upgrade. It also creates the next table.

# Table: `cloud_domain_locks`

| Column | Type | Notes |
| --- | --- | --- |
| `name` | string(253) | Primary key. Always `add` |

Its only row makes adds take turns. It is never deleted.

Reading these tables from an application in another language is not supported in v1.
