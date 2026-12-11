//! `cluelightctl`: commands for the ClueLight host running on this PC.
//!
//! `cluelightctl pin <PIN>` enters the PIN a Moonlight client (Clue) shows into the host, through
//! the host's local pipe `\\.\pipe\ClueLight.Pairing` (`cluelight_pairing.rs` in the host), so that
//! a person or a test agent on this PC can pair a device without the web console's password.
//! The pipe only accepts callers on this PC.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const PIPE_NAME: &str = r"\\.\pipe\ClueLight.Pairing";
const USAGE: &str = "\
Usage:
  cluelightctl pin <PIN> [--name <NAME>] [--device <WAITING DEVICE>] [--access play|view|all]

  Enters the four-digit PIN a device shows while it pairs with this PC.
  --name     the name the device gets (default: the name it asked with)
  --device   which waiting device, by the name it asked with, when several wait
  --access   play (default: play games), view, or all (everything)

Exit codes: 0 sent, 1 refused by the host, 2 usage, 3 host not reachable.";

const EXIT_REFUSED: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_UNREACHABLE: u8 = 3;
/// Windows' "all pipe instances are busy": another caller is being answered.
const ERROR_PIPE_BUSY: i32 = 231;
const BUSY_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
struct Pin {
    pin: String,
    name: String,
    device: String,
    access: String,
}

fn parse(args: &[String]) -> Result<Pin, String> {
    let [command, rest @ ..] = args else {
        return Err("no command".into());
    };
    if command != "pin" {
        return Err(format!("unknown command {command:?}"));
    }
    let [pin, options @ ..] = rest else {
        return Err("pin needs the PIN".into());
    };
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("the PIN must be four digits".into());
    }
    let mut parsed = Pin {
        pin: pin.clone(),
        name: String::new(),
        device: String::new(),
        access: String::new(),
    };
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let field = match option.as_str() {
            "--name" => &mut parsed.name,
            "--device" => &mut parsed.device,
            "--access" => &mut parsed.access,
            other => return Err(format!("unknown option {other:?}")),
        };
        let value = options
            .next()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{option} needs a value"))?;
        *field = value.clone();
    }
    if !matches!(parsed.access.as_str(), "" | "play" | "view" | "all") {
        return Err("--access must be play, view or all".into());
    }
    Ok(parsed)
}

fn request(pin: &Pin) -> Value {
    json!({"pin": pin.pin, "name": pin.name, "device": pin.device, "access": pin.access})
}

/// The host's reply line, as the message to print and whether the PIN was sent.
fn outcome(reply: &str) -> Result<String, String> {
    let reply: Value = serde_json::from_str(reply.trim())
        .map_err(|_| "the host gave no readable answer".to_owned())?;
    if reply["status"] == true {
        let device = reply["device"].as_str().unwrap_or("the device");
        Ok(format!(
            "PIN sent to {device}. The device finishes pairing; a wrong PIN makes it ask again."
        ))
    } else {
        Err(reply["error"]
            .as_str()
            .unwrap_or("the host refused the PIN")
            .to_owned())
    }
}

fn open_pipe() -> std::io::Result<std::fs::File> {
    let started = Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PIPE_NAME)
        {
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && started.elapsed() < BUSY_WAIT =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

fn send(pin: &Pin) -> Result<Result<String, String>, String> {
    let mut pipe = open_pipe().map_err(|error| {
        format!(
            "the ClueLight host is not reachable on this PC ({error}); is a ClueLight build of the host running?"
        )
    })?;
    let mut line = serde_json::to_vec(&request(pin)).map_err(|error| error.to_string())?;
    line.push(b'\n');
    pipe.write_all(&line)
        .and_then(|()| pipe.flush())
        .map_err(|error| format!("could not send the PIN: {error}"))?;
    let mut reply = String::new();
    BufReader::new(pipe)
        .read_line(&mut reply)
        .map_err(|error| format!("could not read the host's answer: {error}"))?;
    Ok(outcome(&reply))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(EXIT_USAGE)
        } else {
            ExitCode::SUCCESS
        };
    }
    let pin = match parse(&args) {
        Ok(pin) => pin,
        Err(error) => {
            eprintln!("cluelightctl: {error}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match send(&pin) {
        Ok(Ok(message)) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Ok(Err(error)) => {
            eprintln!("cluelightctl: the host refused the PIN: {error}");
            ExitCode::from(EXIT_REFUSED)
        }
        Err(error) => {
            eprintln!("cluelightctl: {error}");
            ExitCode::from(EXIT_UNREACHABLE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parses_the_pin_and_its_options() {
        assert_eq!(
            parse(&args(
                "pin 0427 --name Tablet --device Moonlight --access view"
            )),
            Ok(Pin {
                pin: "0427".into(),
                name: "Tablet".into(),
                device: "Moonlight".into(),
                access: "view".into(),
            })
        );
        let plain = parse(&args("pin 1234")).unwrap();
        assert_eq!(
            request(&plain)["access"],
            "",
            "the host applies its default, play"
        );
    }

    #[test]
    fn rejects_bad_command_lines() {
        for line in [
            "pin",
            "pin 123",
            "pin 12345",
            "pin abcd",
            "pin 1234 --name",
            "pin 1234 --access everything",
            "pin 1234 --colour red",
            "pair 1234",
        ] {
            assert!(parse(&args(line)).is_err(), "{line}");
        }
    }

    #[test]
    fn the_request_matches_the_hosts_fields() {
        let pin = parse(&args("pin 1234 --name Tablet")).unwrap();
        let request = request(&pin);
        let mut fields: Vec<_> = request.as_object().unwrap().keys().cloned().collect();
        fields.sort();
        assert_eq!(fields, ["access", "device", "name", "pin"]);
    }

    #[test]
    fn reads_the_hosts_answer() {
        assert!(outcome(r#"{"status":true,"device":"Tablet"}"#)
            .unwrap()
            .contains("Tablet"));
        assert_eq!(
            outcome(r#"{"status":false,"error":"no device is waiting for a PIN"}"#),
            Err("no device is waiting for a PIN".into())
        );
        assert!(outcome("").is_err());
    }
}
