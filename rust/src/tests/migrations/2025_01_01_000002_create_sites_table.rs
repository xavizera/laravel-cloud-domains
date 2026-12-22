use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("sites", |table| {
            table.uuid("uuid").primary();
            table.string("name").nullable();
        })
        .await
}
