mod csv_io;
mod engine;
mod error;

use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use error::Error;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Error> {
    let mut args = env::args_os().skip(1);
    let Some(path) = args.next() else {
        return Err(usage());
    };
    if args.next().is_some() {
        return Err(usage());
    }
    let path = PathBuf::from(path);
    let input = File::open(&path).map_err(|source| Error::Open { path, source })?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    csv_io::process(input, &mut output)?;
    output.flush()?;
    Ok(())
}

fn usage() -> Error {
    Error::Usage("usage: payments-engine <transactions.csv>".to_owned())
}
