use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cloud_domains", |table| {
            table.uuid("id").primary();
            table.string("owner_type");
            // A string holds every kind of key.
            table.string("owner_id");
            table.string("hostname").length(253).unique();
            table.string("state");
            table.string("reason").nullable();
            table.string("operator_error").nullable();
            table.string("environment_id");
            table.string("cloud_id").nullable();
            table.integer("attempt").default(1);
            table.timestamp_tz("create_sent_at").nullable();
            table.timestamp_tz("create_refused_at").nullable();
            table.string("hostname_status").nullable();
            table.string("ssl_status").nullable();
            table.string("origin_status").nullable();
            table.json("dns_records").nullable();
            table.timestamp_tz("activated_at").nullable();
            table.timestamp_tz("checked_at").nullable();
            table.timestamp_tz("next_check_at").nullable().index();
            table.timestamps_tz();

            table.index(["owner_type", "owner_id"]);
        })
        .await
}
