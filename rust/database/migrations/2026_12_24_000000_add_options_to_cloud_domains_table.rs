use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // The defaults fit existing domains, and rows that the previous version still adds.
    tx.schema()
        .alter("cloud_domains", |table| {
            table.boolean("zero_downtime").default(false);
            table.string("cloudflare").default("none");
            table.string("www_redirect").nullable();
            table.boolean("wildcard").default(false);
        })
        .await?;

    // Its only row makes requests that add a hostname take turns.
    tx.schema()
        .create("cloud_domain_locks", |table| {
            table.string("name").length(253).primary();
        })
        .await
}
