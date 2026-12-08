# payments-engine

A synchronous program reads one chronological CSV of transactions and writes the resulting client balances to standard output.

```text
cargo run -- transactions.csv > accounts.csv
```

The command takes exactly one input path. Standard output is reserved for the account CSV. Ignored business operations do not cause failure, but the process exits successfully only when no fatal error follows.

## Input and output

The input header is `type`, `client`, `tx`, and `amount`, matched by those exact names in any order. Whitespace around headers and fields is trimmed. `client` fits in a 16-bit unsigned integer and `tx` in a 32-bit unsigned integer. File order is the processing order.

`deposit` and `withdrawal` require an amount. `dispute`, `resolve`, and `chargeback` name an earlier transaction and may omit the amount; when the cell is present it is not interpreted. A missing mandatory field, an extra field, an unknown type, or an invalid identifier is fatal.

Output columns, in order, are:

```text
client,available,held,total,locked
```

Row order is unspecified. Insignificant trailing decimal zeros do not change the monetary value.

## Architecture

The crate has four modules.

- `main.rs` reads the one operating-system path, opens it, and runs processing against standard output. Fatal errors are printed to standard error and produce a non-zero exit.
- `engine.rs` owns the accounts and the deposit history. It applies one transaction at a time and does no CSV or file I/O.
- `csv_io.rs` reads records, turns each one into a transaction, and writes the account CSV after the input has been processed.
- `error.rs` defines the fatal errors and their diagnostics.

Financial rules stay in the engine. Parsing, files, and the account CSV stay outside it.

## Engineering decisions

Amounts are `rust_decimal::Decimal`. Binary floating point cannot represent values such as 0.1 exactly. A custom fixed-point integer would need its own parser and formatter. `Decimal` represents every accepted amount, and every accepted sum, exactly.

An account stores `available`, `held`, and `locked`. Deriving `total` as `available + held` removes a redundant third balance and the risk that it would disagree with the other two.

Accounts and deposits live in standard `HashMap`s, keyed by client id and transaction id. Both maps are point lookups. Their iteration order is not part of the output contract.

The deposit map keeps successful deposits only. Later dispute, resolve, and chargeback operations refer to those deposits. Withdrawals and rejected rows are not needed again.

The reader yields one record at a time. The program does not build a vector of the file. Account output starts only after every input record has been applied, so a fatal input row does not begin the account CSV.

A committing operation calculates the candidate balances, checks amount, arithmetic, held funds, and magnitude, and only then writes the account and the deposit. A failed check writes neither. An eligible duplicate deposit id is rejected before either map changes.

Transaction operations are the `Operation` enum: `Deposit`, `Withdrawal`, `Dispute`, `Resolve`, or `Chargeback`. A `Transaction` is the struct that carries a client id, a transaction id, and one operation. `apply` returns `Applied` or `Ignored`. `Ignored` is a successful business outcome, not an error. There is no per-reason ignore type.

Direct dependencies:

- `rust_decimal`, with default features off and `std` on, supplies exact decimal parsing and checked addition and subtraction.
- `csv` supplies the streaming reader and writer.
- `serde`, with `derive`, maps input rows and output records.

## Transaction semantics

Each client has one account. `available` can be withdrawn. `held` is reserved by active disputes. A withdrawal commits only when available funds cover the whole amount.

Deposits and withdrawals must be strictly positive. A non-positive amount with valid text is ignored and is not stored. A client that appears only on an ordinary ignored row is still written as a zero, unlocked account.

Only a successful deposit can be disputed, and only while it is in the normal state. The dispute moves that amount from available to held and can make available negative. A repeated dispute of an already disputed deposit is ignored and does not hold the funds twice. Resolving a dispute moves the amount back and returns the deposit to normal, so it can be disputed again. A chargeback removes the amount from held and total, can make total negative, marks that deposit charged back, and locks the account permanently. A charged-back deposit cannot be disputed again.

After the lock, later operations for that client are ignored, including operations that name other deposits. Outstanding holds stay as they are. Other clients continue.

A dispute, resolve, or chargeback must name a deposit that belongs to the same client. An unknown id, a withdrawal id, the wrong client, or the wrong deposit state is ignored.

Original deposit and withdrawal transaction ids are globally unique. Dispute, resolve, and chargeback reuse those identifiers. An otherwise eligible deposit that reuses a retained deposit id is fatal and does not create or modify an account. Eligible means the amount text is valid, the amount is strictly positive, and the account is missing or unlocked. A deposit to a locked account, and a non-positive deposit, remain ordinary ignores when their text is valid. Withdrawal history is not retained, so repeated withdrawal ids are not detected.

Consumed amounts use exact decimal text: an optional sign, digits, an optional point, and at most four digits after the point. At least one digit is required, so `.5` is accepted. There is no exponent and no rounding. `1.23000` is fatal. The absolute value of a consumed amount, and of available, held, and total, must be at most 10^24. That limit is a safety policy. It is below the largest value `Decimal` can represent.

## Errors

An ignored deposit, withdrawal, dispute, resolve, or chargeback is ordinary business rejection and does not itself fail the process. The process continues, and it exits 0 only when no fatal error follows.

Invalid input and failed financial checks are fatal. Examples are a bad amount, an extra CSV field, an eligible duplicate deposit, arithmetic that does not fit, and a candidate balance past 10^24. The diagnostic goes to standard error and the exit status is non-zero. The account CSV is produced only after input processing completes. A failure while writing that CSV can occur after bytes have already reached standard output, so an output error does not imply an empty standard output stream.

## Complexity

`n` is the number of input records, `c` is the number of clients encountered, and `d` is the number of successful deposits.

With bounded record sizes, processing is amortized O(`n`) under ordinary hash-map behaviour. That is the expected cost, not a worst-case guarantee. Retained domain state is O(`c` + `d`), apart from I/O buffers and the current record. Streaming avoids keeping the whole file. It does not avoid keeping the successful deposits that later reference operations look up.

## Verification

Unit tests exercise the engine and the CSV boundary: deposit and withdrawal rules, dispute lifecycle, negative available and total balances, locking, duplicate deposits, exact decimals, the 10^24 boundary, and fatal input that writes no account CSV. Executable integration tests run the compiled `payments-engine` binary through `CARGO_BIN_EXE_payments-engine`. They check the account CSV, argument handling, fatal input, a non-UTF-8 path on Unix, and a generated 21,000-record stream (10,000 clients and 20,000 successful deposits) whose balances match an independent total.

The verified Unix suite has 30 unit tests and 6 integration tests. The commands are:

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo build`
- `cargo test`

One local debug-build run of that 21,000-record input, measured once with GNU `time -v`, finished in 0.12s wall time with a 4,440 KB maximum resident set. That is a single observation of an unoptimized build, not a benchmark or a scaling result.

## Development

This application was developed in a human-directed, AI-assisted workflow. ChatGPT assisted with comparative design analysis, architectural review, and implementation prompt preparation. Cursor implemented the approved design and assisted with testing and code review. cursor-hub provided the development workflow, design logging, and verification guidance. Engineering decisions, scope, and approval stayed under human direction. The contributing AI transcripts are supplied separately and are not part of this repository.
