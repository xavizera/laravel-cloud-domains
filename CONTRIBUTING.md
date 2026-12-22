# Contributing

Issues and pull requests are welcome. For a larger change, open an issue first so we can agree on the direction.

## Layout

- `shared/` describes how every package behaves, with fixtures that their tests read.
- `php/` is the Laravel package. Its `composer.json` is in the root because Composer needs it there.
- `go/` is the Laravel Go package, a Go module of its own.
- `rust/` is the Laravel Rust package, a crate of its own.

To change behavior, change the specification and fixtures in `shared/` first, then the code.

## Tests

Every package runs the flows in `shared/fixtures/scenarios.json`. Test on a database server too, because row locks and key types behave differently there.

### PHP

```bash
composer install
composer test
composer analyse
composer format
```

Tests use SQLite by default. The concurrency tests need a real database server, so they're skipped there. To run them, point the tests at an empty database, because they drop every table in it:

```bash
DB_CONNECTION=pgsql DB_HOST=127.0.0.1 DB_DATABASE=cloud_domains_test DB_USERNAME=root DB_PASSWORD= composer test
```

### Go

```bash
cd go
go vet ./...
go test -race ./...
```

To use a database server, name an empty database, because some tests drop every table in it. Use `mariadb://` for MariaDB:

```bash
TEST_DATABASE_URL=postgres://root@127.0.0.1/cloud_domains_test go test -race ./...
```

### Rust

```bash
cd rust
cargo fmt --check
cargo clippy --all-targets
cargo test
```

`TEST_DATABASE_URL` works as it does for Go:

```bash
TEST_DATABASE_URL=postgres://root@127.0.0.1/cloud_domains_test cargo test
```

Never put real tokens, customer domains or Laravel Cloud IDs in code, fixtures or issues.
