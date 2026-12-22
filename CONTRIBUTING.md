# Contributing

Issues and pull requests are welcome. For a larger change, open an issue first so we can agree on the direction.

## Layout

- `shared/` describes how every package behaves, with fixtures that their tests read.
- `php/` is the Laravel package. Its `composer.json` is in the root because Composer needs it there.

To change behavior, change the specification and fixtures in `shared/` first, then the code.

## Tests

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

Never put real tokens, customer domains or Laravel Cloud IDs in code, fixtures or issues.
