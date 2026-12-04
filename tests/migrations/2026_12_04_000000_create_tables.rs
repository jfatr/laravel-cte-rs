use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.big_integer("parent_id").nullable();
            table.string("name");
            table.big_integer("followers");
        })
        .await?;
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.foreign_id("user_id").constrained();
            table.string("title");
            table.big_integer("views");
        })
        .await?;
    tx.schema()
        .create("profiles", |table| {
            table.id();
            table.big_integer("user_id");
            table.string("name");
        })
        .await
}
