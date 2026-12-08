use std::fmt::Write;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

struct TempCsv {
    path: PathBuf,
}

impl TempCsv {
    fn write(contents: &str) -> Self {
        let file = Self::create();
        fs::write(&file.path, contents).unwrap();
        file
    }

    fn create() -> Self {
        let n = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "payments-engine-{}-{nanos}-{n}.csv",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TempCsv {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn exe() -> &'static str {
    // Cargo keeps the hyphen from the binary target name.
    env!("CARGO_BIN_EXE_payments-engine")
}

fn run(path: &std::ffi::OsStr) -> Output {
    Command::new(exe()).arg(path).output().unwrap()
}

fn minor(text: &str) -> i128 {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, fractional) = text.split_once('.').unwrap_or((text, ""));
    assert!(fractional.len() <= 4, "{text}");
    assert!(
        whole.bytes().all(|byte| byte.is_ascii_digit())
            && fractional.bytes().all(|byte| byte.is_ascii_digit())
            && (!whole.is_empty() || !fractional.is_empty()),
        "{text}"
    );
    let mut digits = String::new();
    if whole.is_empty() {
        digits.push('0');
    } else {
        digits.push_str(whole);
    }
    digits.push_str(fractional);
    for _ in fractional.len()..4 {
        digits.push('0');
    }
    let value: i128 = digits.parse().unwrap();
    if negative { -value } else { value }
}

fn accounts(stdout: &[u8]) -> Vec<(u16, i128, i128, i128, bool)> {
    let text = std::str::from_utf8(stdout).unwrap();
    let mut lines = text.lines().filter(|line| !line.is_empty());
    assert_eq!(lines.next().unwrap(), "client,available,held,total,locked");
    let mut rows = Vec::new();
    for line in lines {
        let columns: Vec<&str> = line.split(',').collect();
        assert_eq!(columns.len(), 5, "{line}");
        let available = minor(columns[1]);
        let held = minor(columns[2]);
        let total = minor(columns[3]);
        assert_eq!(total, available + held, "{line}");
        let locked = match columns[4] {
            "true" => true,
            "false" => false,
            other => panic!("unexpected locked flag {other}"),
        };
        rows.push((columns[0].parse().unwrap(), available, held, total, locked));
    }
    rows.sort_by_key(|row| row.0);
    rows
}

#[test]
fn executable_writes_only_the_calculated_account_csv() {
    let input = TempCsv::write(
        "\
type,client,tx,amount
deposit,1,1,100
deposit,1,2,50
withdrawal,1,3,120
dispute,1,1
dispute,1,2
resolve,1,1
chargeback,1,2
deposit,1,4,200
",
    );
    let output = run(input.path.as_os_str());
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stderr.is_empty());
    assert_eq!(
        accounts(&output.stdout),
        vec![(1, minor("-20"), minor("0"), minor("-20"), true)]
    );
}

#[test]
fn cli_rejects_the_wrong_number_of_arguments() {
    for args in [
        Vec::<&std::ffi::OsStr>::new(),
        vec![std::ffi::OsStr::new("a"), std::ffi::OsStr::new("b")],
    ] {
        let output = Command::new(exe()).args(&args).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let message = stderr(&output);
        assert!(
            message.contains("usage: payments-engine <transactions.csv>"),
            "{message}"
        );
    }
}

#[test]
fn missing_file_is_reported_on_stderr() {
    let path = std::env::temp_dir().join(format!(
        "payments-engine-missing-{}-{}.csv",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&path);
    let output = run(path.as_os_str());
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let message = stderr(&output);
    assert!(message.contains("failed to open"), "{message}");
}

#[test]
fn fatal_input_exits_nonzero_without_a_balance_csv() {
    let input = TempCsv::write(
        "\
type,client,tx,amount
deposit,1,1,5
deposit,1,2,1.23000
",
    );
    let output = run(input.path.as_os_str());
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let message = stderr(&output);
    assert!(message.contains("invalid amount"), "{message}");
    assert!(message.contains("1.23000"), "{message}");

    let duplicate = TempCsv::write(
        "\
type,client,tx,amount
deposit,1,1,5
deposit,1,1,3
",
    );
    let output = run(duplicate.path.as_os_str());
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let message = stderr(&output);
    assert!(
        message.contains("transaction 1: duplicate deposit id"),
        "{message}"
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_filename_is_processed_without_string_conversion() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let mut bytes = std::env::temp_dir().as_os_str().as_bytes().to_vec();
    if !bytes.ends_with(b"/") {
        bytes.push(b'/');
    }
    bytes.extend_from_slice(b"payments-engine-");
    bytes.extend_from_slice(std::process::id().to_string().as_bytes());
    bytes.extend_from_slice(b"-");
    bytes.extend_from_slice(format!("{:x}", NEXT_FILE.fetch_add(1, Ordering::Relaxed)).as_bytes());
    bytes.push(0xff);
    bytes.push(0xfe);
    bytes.extend_from_slice(b".csv");
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    assert!(path.to_str().is_none());
    fs::write(&path, "type,client,tx,amount\ndeposit,1,1,2.5\n").unwrap();
    let _cleanup = TempCsv { path: path.clone() };

    let output = Command::new(exe()).arg(&path).output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stderr.is_empty());
    assert_eq!(
        accounts(&output.stdout),
        vec![(1, minor("2.5"), minor("0"), minor("2.5"), false)]
    );
}

#[test]
fn large_stream_balances_match_the_independent_total() {
    const CLIENTS: u16 = 10_000;
    let mut body = String::with_capacity(usize::from(CLIENTS) * 80);
    body.push_str("type,client,tx,amount\n");
    let mut records = 0usize;
    let mut deposits = 0usize;
    for client in 1..=CLIENTS {
        let low = u32::from(client) * 2;
        let high = low + 1;
        writeln!(body, "deposit,{client},{high},2.5").unwrap();
        writeln!(body, "deposit,{client},{low},1.25").unwrap();
        records += 2;
        deposits += 2;
        if client % 10 == 0 {
            writeln!(body, "withdrawal,{client},{},100", low + 100_000).unwrap();
            records += 1;
        }
    }
    assert_eq!(CLIENTS, 10_000);
    assert_eq!(deposits, 20_000);
    assert_eq!(records, 21_000);

    let input = TempCsv::write(&body);
    let started = std::time::Instant::now();
    let output = run(input.path.as_os_str());
    let elapsed = started.elapsed();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stderr.is_empty());
    let rows = accounts(&output.stdout);
    assert_eq!(rows.len(), usize::from(CLIENTS));
    let expected = minor("3.75");
    for (expected_client, (client, available, held, total, locked)) in (1..=CLIENTS).zip(rows) {
        assert_eq!(client, expected_client);
        assert_eq!(available, expected, "client {client}");
        assert_eq!(held, 0);
        assert_eq!(total, expected);
        assert!(!locked);
    }
    eprintln!(
        "large stream: records={records} clients={CLIENTS} deposits={deposits} elapsed={elapsed:?}"
    );
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
