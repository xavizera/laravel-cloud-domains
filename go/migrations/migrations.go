// Package migrations creates the tables of the clouddomains package.
package migrations

import (
	"context"

	"go.laravel.com/db"
	"go.laravel.com/schema"
)

// All lists the package's migrations, which clouddomains registers itself.
var All = []db.Migration{
	{Name: "2026_01_01_000000_create_cloud_domains_table", Run: createCloudDomainsTable},
}

func createCloudDomainsTable(ctx context.Context) error {
	return schema.Create(ctx, "cloud_domains", func(table *schema.Blueprint) {
		table.UUID("id").Primary()
		table.String("owner_type")
		// A string holds every kind of key.
		table.String("owner_id")
		table.String("hostname").Length(253).Unique()
		table.String("state")
		table.String("reason").Nullable()
		table.String("operator_error").Nullable()
		table.String("environment_id")
		table.String("cloud_id").Nullable()
		table.Integer("attempt").Default(1)
		table.TimestampTZ("create_sent_at").Nullable()
		table.TimestampTZ("create_refused_at").Nullable()
		table.String("hostname_status").Nullable()
		table.String("ssl_status").Nullable()
		table.String("origin_status").Nullable()
		table.JSON("dns_records").Nullable()
		table.TimestampTZ("activated_at").Nullable()
		table.TimestampTZ("checked_at").Nullable()
		table.TimestampTZ("next_check_at").Nullable().Index()
		table.TimestampsTZ()
		table.Index("owner_type", "owner_id")
	})
}
