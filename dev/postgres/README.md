# A PostgreSQL to try the plugin on

```sh
docker compose -f dev/postgres/compose.yml up -d
```

Host `127.0.0.1`, port `55432`, database `shop`, user `dev`, password `secret`.
`seed.sql` fills it the first time: customers, products, orders and their
lines, a table with every kind of value, a view and a materialized view,
functions, a trigger, a sequence, a table without a key, a schema `sales`
with names that need quoting, a schema `staging` to compare with `public`,
a role `reader` that only reads, and an empty database `archive`.
`docker compose -f dev/postgres/compose.yml down -v` throws it all away.

The tests that need it:

```sh
cargo build --bin ardoise-db-postgres
ARDOISE_DB_DRIVER=$PWD/target/debug/ardoise-db-postgres \
SE_PG_TEST=127.0.0.1:55432:shop:dev:secret cargo test live_ -- --ignored
```
