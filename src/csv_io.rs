use std::io::{Read, Write};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::engine::{self, Account, Engine, Operation, Transaction};
use crate::error::{Error, InputKind, ProcessingError, input};

/// `flexible` is enabled only so a dispute, resolve, or chargeback may omit the
/// trailing amount. Records with extra fields, or without type, client, and tx,
/// are rejected before they are applied.
pub(crate) fn process(input: impl Read, output: impl Write) -> Result<(), Error> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(input);
    {
        let headers = reader.headers()?;
        validate_headers(headers)?;
    }
    let headers = reader.headers()?.clone();

    let mut engine = Engine::new();
    for record in reader.records() {
        let record = record?;
        engine.apply(transaction_from(&headers, &record)?)?;
    }
    write_accounts(&engine, output)
}

fn validate_headers(headers: &csv::StringRecord) -> Result<(), Error> {
    const NAMES: [&str; 4] = ["type", "client", "tx", "amount"];
    if headers.len() != NAMES.len() {
        return Err(input(1, InputKind::Header));
    }
    let mut seen = [false; 4];
    for header in headers.iter() {
        match NAMES.iter().position(|name| *name == header) {
            Some(index) if !seen[index] => seen[index] = true,
            _ => return Err(input(1, InputKind::Header)),
        }
    }
    Ok(())
}

fn transaction_from(
    headers: &csv::StringRecord,
    record: &csv::StringRecord,
) -> Result<Transaction, Error> {
    let line = record
        .position()
        .map(|position| position.line())
        .unwrap_or(0);
    if record.len() > headers.len() {
        return Err(input(line, InputKind::UnexpectedField));
    }
    if record.len() < 3 {
        let field = match record.len() {
            0 => "type",
            1 => "client",
            _ => "tx",
        };
        return Err(input(line, InputKind::MissingField { field }));
    }

    let row: RawRow = record
        .deserialize(Some(headers))
        .map_err(|source| Error::Csv {
            line: Some(line),
            source,
        })?;
    if row.kind.is_empty() {
        return Err(input(line, InputKind::MissingField { field: "type" }));
    }

    let op = match row.kind.as_str() {
        "deposit" => Operation::Deposit(required_amount(line, row.amount)?),
        "withdrawal" => Operation::Withdrawal(required_amount(line, row.amount)?),
        "dispute" => Operation::Dispute,
        "resolve" => Operation::Resolve,
        "chargeback" => Operation::Chargeback,
        _ => {
            return Err(input(line, InputKind::UnknownType { value: row.kind }));
        }
    };
    Ok(Transaction {
        client: row.client,
        tx: row.tx,
        op,
    })
}

fn required_amount(line: u64, amount: Option<String>) -> Result<Decimal, Error> {
    let Some(raw) = amount.filter(|value| !value.is_empty()) else {
        return Err(input(line, InputKind::MissingField { field: "amount" }));
    };
    parse_consumed_amount(&raw).map_err(|_| input(line, InputKind::Amount { value: raw }))
}

fn parse_consumed_amount(raw: &str) -> Result<Decimal, ()> {
    if !is_plain_decimal(raw) {
        return Err(());
    }
    let amount = Decimal::from_str_exact(raw).map_err(|_| ())?;
    if amount.scale() > 4 || exceeds_limit(amount) {
        return Err(());
    }
    Ok(amount)
}

/// Plain decimal text with at most four digits after the point. A leading digit before
/// the point is optional (`.5`). At least one digit is required. No exponent and no rescaling.
fn is_plain_decimal(raw: &str) -> bool {
    let rest = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    let Some((whole, fractional)) = rest.split_once('.') else {
        return !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit());
    };
    let has_digit = !whole.is_empty() || !fractional.is_empty();
    whole.bytes().all(|byte| byte.is_ascii_digit())
        && fractional.len() <= 4
        && fractional.bytes().all(|byte| byte.is_ascii_digit())
        && has_digit
}

fn exceeds_limit(amount: Decimal) -> bool {
    let limit = engine::monetary_limit();
    amount > limit || amount < -limit
}

fn write_accounts(engine: &Engine, output: impl Write) -> Result<(), Error> {
    let mut writer = csv::Writer::from_writer(output);
    let mut wrote_row = false;
    for (client, account) in engine.accounts() {
        writer.serialize(account_record(client, account)?)?;
        wrote_row = true;
    }
    if !wrote_row {
        writer.write_record(["client", "available", "held", "total", "locked"])?;
    }
    writer.flush()?;
    Ok(())
}

fn account_record(client: u16, account: &Account) -> Result<AccountRecord, Error> {
    let total = account
        .total()
        .ok_or(ProcessingError::AccountTotal { client })?;
    Ok(AccountRecord {
        client,
        available: account.available().to_string(),
        held: account.held().to_string(),
        total: total.to_string(),
        locked: account.locked(),
    })
}

#[derive(Debug, Deserialize)]
struct RawRow {
    #[serde(rename = "type")]
    kind: String,
    client: u16,
    tx: u32,
    amount: Option<String>,
}

#[derive(Debug, Serialize)]
struct AccountRecord {
    client: u16,
    available: String,
    held: String,
    total: String,
    locked: bool,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rust_decimal::Decimal;

    use super::*;
    use crate::error::InputError;

    fn run(csv_text: &str) -> Result<String, Error> {
        let mut output = Vec::new();
        process(csv_text.as_bytes(), &mut output)?;
        String::from_utf8(output)
            .map_err(|error| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error)))
    }

    fn accounts_of(csv_text: &str) -> HashMap<u16, (Decimal, Decimal, Decimal, bool)> {
        let output = run(csv_text).unwrap_or_else(|error| panic!("{error}"));
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(output.as_bytes());
        let mut accounts = HashMap::new();
        for record in reader.records() {
            let record = record.unwrap();
            let client: u16 = record.get(0).unwrap().parse().unwrap();
            let available = Decimal::from_str_exact(record.get(1).unwrap()).unwrap();
            let held = Decimal::from_str_exact(record.get(2).unwrap()).unwrap();
            let total = Decimal::from_str_exact(record.get(3).unwrap()).unwrap();
            let locked: bool = record.get(4).unwrap().parse().unwrap();
            assert_eq!(total, available.checked_add(held).unwrap());
            accounts.insert(client, (available, held, total, locked));
        }
        accounts
    }

    fn money(raw: &str) -> Decimal {
        Decimal::from_str_exact(raw).unwrap()
    }

    #[test]
    fn sample_stream_matches_expected_balances() {
        let accounts = accounts_of(
            "\
type, client, tx, amount
deposit, 1, 1, 1.0
deposit, 2, 2, 2.0
deposit, 1, 3, 2.0
withdrawal, 1, 4, 1.5
withdrawal, 2, 5, 3.0
",
        );
        assert_eq!(
            accounts[&1],
            (money("1.5"), money("0"), money("1.5"), false)
        );
        assert_eq!(
            accounts[&2],
            (money("2.0"), money("0"), money("2.0"), false)
        );
    }

    #[test]
    fn reference_amount_is_not_interpreted() {
        let disputed = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,5.0000
dispute,1,1,1.23456
",
        );
        assert_eq!(disputed[&1], (money("0"), money("5"), money("5"), false));

        let locked = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,5
dispute,1,1
chargeback,1,1
",
        );
        assert_eq!(locked[&1], (money("0"), money("0"), money("0"), true));
    }

    #[test]
    fn leading_dot_amounts_parse_exactly() {
        let accounts = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,0.5
deposit,1,2,.5
deposit,1,3,+.5
deposit,1,4,.0001
",
        );
        assert_eq!(accounts[&1].0, money("1.5001"));

        let ignored = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,-.5
",
        );
        assert_eq!(ignored[&1], (money("0"), money("0"), money("0"), false));

        let disputed = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,1
dispute,1,1,.
",
        );
        assert_eq!(disputed[&1], (money("0"), money("1"), money("1"), false));

        for csv_text in [
            "type,client,tx,amount\ndeposit,1,1,.00001\n",
            "type,client,tx,amount\ndeposit,1,1,1.23000\n",
            "type,client,tx,amount\ndeposit,1,1,.\n",
            "type,client,tx,amount\ndeposit,1,1,1e-4\n",
        ] {
            let mut output = Vec::new();
            let error = process(csv_text.as_bytes(), &mut output).unwrap_err();
            assert!(output.is_empty(), "{csv_text}");
            assert!(
                matches!(
                    error,
                    Error::Input(InputError {
                        kind: InputKind::Amount { .. },
                        ..
                    })
                ),
                "{csv_text}: {error}"
            );
        }
    }

    #[test]
    fn consumed_amounts_keep_exact_four_place_text() {
        let accounts = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,1.2300
",
        );
        assert_eq!(accounts[&1].0, money("1.2300"));

        let mut output = Vec::new();
        let error = process(
            "\
type,client,tx,amount
deposit,1,1,5
deposit,1,2,1.23000
"
            .as_bytes(),
            &mut output,
        )
        .unwrap_err();
        assert!(output.is_empty());
        assert!(matches!(
            error,
            Error::Input(InputError {
                kind: InputKind::Amount { .. },
                ..
            })
        ));
    }

    #[test]
    fn structural_failures_write_no_csv() {
        let cases = [
            "type,client,tx,amount\ndeposit,1,1,1.0,extra\n",
            "type,client,tx,amount\ndeposit,1,1\n",
            "type,client,tx,amount\ntransfer,1,1,1.0\n",
            "type,client,tx\ndeposit,1,1,1.0\n",
        ];
        for csv_text in cases {
            let mut output = Vec::new();
            assert!(
                process(csv_text.as_bytes(), &mut output).is_err(),
                "{csv_text}"
            );
            assert!(output.is_empty(), "{csv_text}");
        }
    }

    #[test]
    fn header_only_input_writes_the_header() {
        let output = run("type,client,tx,amount\n").unwrap();
        assert_eq!(output.trim_end(), "client,available,held,total,locked");
    }

    #[test]
    fn headers_are_matched_by_name_and_rows_stay_in_file_order() {
        let accounts = accounts_of(
            "\
 amount , tx , client , type 
 1.50 , 40 , 3 , deposit 
 0.25 , 2 , 3 , withdrawal 
 1 , 7 , 4 , deposit 
",
        );
        assert_eq!(
            accounts[&3],
            (money("1.25"), money("0"), money("1.25"), false)
        );
        assert_eq!(accounts[&4], (money("1"), money("0"), money("1"), false));
    }

    #[test]
    fn empty_reference_amount_is_ignored() {
        let disputed = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,4.0
dispute,1,1,
",
        );
        assert_eq!(disputed[&1], (money("0"), money("4"), money("4"), false));

        let resolved = accounts_of(
            "\
type,client,tx,amount
deposit,1,1,4.0
dispute,1,1,
resolve,1,1,
",
        );
        assert_eq!(resolved[&1], (money("4"), money("0"), money("4"), false));
    }

    #[test]
    fn maximum_client_and_transaction_ids_are_accepted() {
        let accounts = accounts_of(
            "\
type,client,tx,amount
deposit,65535,4294967295,1.5
",
        );
        assert_eq!(
            accounts[&65535],
            (money("1.5"), money("0"), money("1.5"), false)
        );
    }

    #[test]
    fn invalid_identifiers_and_over_limit_amounts_are_fatal() {
        let over = engine::monetary_limit()
            .checked_add(Decimal::ONE)
            .unwrap()
            .to_string();
        let fatal = [
            "type,client,tx,amount\ndeposit,abc,1,1.0\n",
            "type,client,tx,amount\ndeposit,1,xyz,1.0\n",
            "type,client,tx,amount\ndeposit,65536,1,1.0\n",
            "type,client,tx,amount\ndeposit,1,4294967296,1.0\n",
            "type,client,tx,amount\ndeposit,1,1,1.2.3\n",
            "type,client,tx,amount\ndeposit,1\n",
        ];
        for csv_text in fatal {
            let mut output = Vec::new();
            assert!(
                process(csv_text.as_bytes(), &mut output).is_err(),
                "{csv_text}"
            );
            assert!(output.is_empty(), "{csv_text}");
        }

        let mut output = Vec::new();
        let input = format!("type,client,tx,amount\ndeposit,1,1,5\ndeposit,1,2,{over}\n");
        let error = process(input.as_bytes(), &mut output).unwrap_err();
        assert!(output.is_empty());
        assert!(matches!(
            error,
            Error::Input(InputError {
                kind: InputKind::Amount { .. },
                ..
            })
        ));

        let limit = engine::monetary_limit().to_string();
        let accounts = accounts_of(&format!("type,client,tx,amount\ndeposit,1,1,{limit}\n"));
        assert_eq!(accounts[&1].0, engine::monetary_limit());
        assert_eq!(accounts[&1].2, engine::monetary_limit());
    }
}
