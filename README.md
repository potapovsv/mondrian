# Welcome to Mondrian
Mondrian is an Online Analytical Processing (OLAP) server that enables business users to analyze large quantities of data in real-time.

## Sub modules
  * **mondrian** - the core mondrian java library
  * **workbench** - A desktop GUI for generating Mondrian schemas

## Rust migration

The Cargo workspace contains the Rust implementation alongside the Java reference used for compatibility testing. The migration is still in progress; the complete Mondrian compatibility matrix has not yet passed.

### Build and test

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

### Load FoodMart into MySQL

Create the database first, then load the original FoodMart archive:

```bash
cargo run -p mondrian-test-support --bin mondrian-load-foodmart -- \
  --database-url 'mysql://USER:PASSWORD@HOST/foodmart' \
  --drop-existing
```

### Execute MDX

```bash
cargo run -p mondrian-cli -- \
  --database-url 'mysql://USER:PASSWORD@HOST/foodmart' \
  --catalog demo/FoodMart.xml \
  --mdx 'SELECT {[Measures].[Unit Sales]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]'
```

Use `--json` for typed JSON output, `--file` to read MDX from a file, or `--list-cubes` to inspect the catalog.

### XML/A server

```bash
cargo run -p mondrian-xmla --bin mondrian-xmla -- \
  --database-url 'mysql://USER:PASSWORD@HOST/foodmart' \
  --catalog demo/FoodMart.xml \
  --listen 127.0.0.1:8080
```

The SOAP endpoint is `POST /xmla`.

### Schema Workbench

```bash
cargo run -p mondrian-workbench
```

The native Workbench supports schema editing, validation, database metadata and asynchronous MDX queries.

### FoodMart integration test

With a populated FoodMart database:

```bash
MONDRIAN_TEST_MYSQL_URL='mysql://USER:PASSWORD@HOST/foodmart' \
  cargo test -p mondrian-rolap executes_real_foodmart_query -- --ignored
```

### Results expected by the Java test suite

`crates/mondrian-test-support/fixtures/java` holds queries and expected results taken from the assertions of the Java tests, one file for each test class. Create them again after a change in the Java tests:

```bash
cargo run -p mondrian-test-support --bin mondrian-extract-java-cases
```

Compare the engine with them on a populated FoodMart database:

```bash
cargo build -p mondrian-cli
cargo run -p mondrian-test-support --bin mondrian-check-java-cases -- \
  --database-url 'mysql://USER:PASSWORD@HOST/foodmart' \
  --compare crates/mondrian-test-support/fixtures/java-baseline.tsv
```

The summary separates wrong results from queries that the engine does not support yet. `--filter FunctionTest.testOrder` runs a part of the cases, `--report FILE` writes one line for every case. Cases that depend on Mondrian properties or on a branch in the test run only with `--all`. Assertions against a schema that the test builds itself are not extracted.

## Java reference build

See `mondrian/README.md` for the Maven build and the original integration-test configuration.
