# payments-engine

Reads a chronological CSV of transactions and writes client account balances to standard output.

```text
cargo run -- transactions.csv > accounts.csv
```

The input has columns `type`, `client`, `tx`, and `amount`. Whitespace around fields is accepted. Dispute, resolve, and chargeback rows may omit the trailing amount. Standard output is only the account CSV. A fatal input prints a message on standard error and exits non-zero, without an account CSV.

## Accounts

Each client has one account. `available` is funds that can be withdrawn. `held` is funds locked by an active dispute. `total` is `available + held` and is derived, not stored. `locked` becomes true when a chargeback occurs.

Amounts are exact decimals with at most four fractional digits. The absolute value of an amount, and of available, held, and total funds, cannot exceed 10^24. Values are not rounded to fit those limits.

## Transactions

Deposits increase available and total funds. Withdrawals decrease them, and only when available funds cover the full amount. A deposit or withdrawal amount must be strictly positive; otherwise the transaction is ignored.

Only a successful deposit can be disputed, and only while that deposit is in its normal state. The dispute moves the deposit amount from available to held. Available funds may become negative. Resolving a dispute moves that amount back. A chargeback removes it from held and total funds, which may make the total negative, and locks the account permanently.

After a chargeback, later transactions for that client are ignored. Other clients are unaffected. A dispute, resolve, or chargeback names the deposit by transaction id and does not read the amount cell. An unknown id, the wrong client, or the wrong deposit state is ignored.

An otherwise eligible deposit that reuses a retained deposit id is a fatal input error and does not change either account. Withdrawal ids are not stored.

## Tests

`cargo test` covers holds, negative balances, chargeback locking, duplicate deposits, ignored reference amounts, and the four-digit amount limit.
