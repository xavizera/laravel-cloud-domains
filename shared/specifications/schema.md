# Table: `cloud_domains`

| Column | Type | Notes |
| --- | --- | --- |
| `id` | UUID | The claim ID. Primary key |
| `owner_type`, `owner_id` | string, key type of the app | Indexed together |
| `hostname` | string(253) | Normalized. Unique. Used to resolve |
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

Reading this table from an application in another language is not supported in v1.
