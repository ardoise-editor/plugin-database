# A MySQL and a MariaDB to try the plugin on

```sh
docker compose -f dev/mysql/compose.yml up -d --wait
```

| | MySQL 8.4 | MariaDB 11 |
|---|---|---|
| Host | `127.0.0.1` | `127.0.0.1` |
| Port | `53306` | `53307` |
| Database | `shop` | `shop` |
| User | `dev` / `secret` (or `root` / `secret`) | `dev` / `secret` (or `root` / `secret`) |

`seed.sql` fills both the first time, in the same way as the PostgreSQL of
`dev/postgres`:
- customers (1 200), products, orders (3 000) and their lines;
- a table with every kind of value MySQL has;
- a view, a function, a procedure and a trigger;
- a table without a key;
- a database `sales` with names that need quoting;
- a database `staging` to compare with `shop`;
- a user `reader` / `reader` that only reads;
- an empty database `archive`.

`docker compose -f dev/mysql/compose.yml down -v` throws it all away.

The tests that need them:

```sh
cargo build --bins
D=$PWD/target/debug
ARDOISE_DB_DRIVER_MYSQL=$D/ardoise-db-mysql \
SE_MY_TEST=127.0.0.1:53306:shop:root:secret SE_MARIA_TEST=127.0.0.1:53307:shop:root:secret \
cargo test live_ -- --ignored
ARDOISE_TEST_MYSQL=127.0.0.1:53306:root:secret:shop cargo test --bin ardoise-db-mysql
```
