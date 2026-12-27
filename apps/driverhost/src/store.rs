use super::*;
use alloc::vec;
use profile::*;

fn slot(args: &Value) -> Option<usize> {
    let n = args.get("slot")?.as_f64()?;
    (n >= 0. && n < SLOTS as f64 && n == n as usize as f64).then_some(n as usize)
}
fn file(slot: usize, part: u8) -> String {
    String::from(core::str::from_utf8(&path(slot, part)).unwrap())
}
fn read(slot: usize) -> Option<[u8; 4]> {
    let mut state = INITIAL;
    match kingy::read_file(&file(slot, b's'), &mut state) {
        None => Some(INITIAL),
        Some(4) if valid_state(state) => Some(state),
        _ => None,
    }
}
fn save(slot: usize, state: [u8; 4]) -> Option<()> {
    if !valid_state(state) {
        return None;
    }
    kingy::write_file(&file(slot, b's'), &state)?;
    (read(slot)? == state).then_some(())
}
fn checked(request: &[u8]) -> Option<Value> {
    if request.len() > LIMIT {
        return None;
    }
    Value::parse(core::str::from_utf8(request).ok()?)
}
pub fn list(_: &[u8]) -> String {
    let mut out = String::from("[");
    for i in 0..SLOTS {
        if i > 0 {
            out.push(',');
        }
        let Some([active, previous, pending, status]) = read(i) else {
            out.push_str(r#"{"error":"invalid state"}"#);
            continue;
        };
        let state = match status {
            b'1' => "starting",
            b'2' => "rolled back",
            b'3' => "disabled",
            _ if pending != EMPTY => "pending",
            _ if active != EMPTY => "active",
            _ => "empty",
        };
        write!(
            out,
            r#"{{"slot":{i},"state":"{state}","active":"{}","previous":"{}","pending":"{}"}}"#,
            active as char, previous as char, pending as char
        )
        .unwrap();
    }
    out.push(']');
    out
}

pub fn install(request: &[u8]) -> String {
    let Some(i) = checked(request).as_ref().and_then(slot) else {
        return String::from(r#"{"error":"expected slot 0..7 and source"}"#);
    };
    let mut result = [0u8; 1024];
    let Some(n) = kingy::call("driverhost.validate", request, &mut result) else {
        return String::from(r#"{"error":"validation failed"}"#);
    };
    if result.get(..n) != Some(b"ok") {
        return String::from(
            core::str::from_utf8(result.get(..n).unwrap_or_default())
                .ok()
                .filter(|s| Value::parse(s).is_some())
                .unwrap_or(r#"{"error":"invalid driver"}"#),
        );
    }
    let _ = kingy::create_dir("appdata");
    let _ = kingy::create_dir("appdata/driverhost");
    let staged = (|| {
        let [current, previous, _, status] = read(i)?;
        if status == b'1' {
            return None;
        }
        let target = if current == b'a' || (current == EMPTY && previous == b'a') {
            b'b'
        } else {
            b'a'
        };
        let name = file(i, target);
        kingy::write_file(&name, request)?;
        let mut bytes = vec![0; request.len()];
        if kingy::read_file(&name, &mut bytes)? != request.len() || bytes != request {
            return None;
        }
        save(
            i,
            [
                current,
                if previous == target { EMPTY } else { previous },
                target,
                b'0',
            ],
        )
    })();
    String::from(if staged.is_some() {
        r#"{"status":"pending reboot"}"#
    } else {
        r#"{"error":"could not store driver"}"#
    })
}
pub fn manage(request: &[u8]) -> String {
    let result = (|| {
        let args = checked(request)?;
        let i = slot(&args)?;
        let [active, previous, pending, status] = read(i)?;
        if status == b'1' {
            return None;
        }
        let next = match args.get("action")?.as_str()? {
            "rollback" if pending != EMPTY => [active, previous, EMPTY, b'0'],
            "rollback" if previous != EMPTY => [active, EMPTY, previous, b'0'],
            "disable" if active != EMPTY || pending != EMPTY => [
                EMPTY,
                if active != EMPTY { active } else { pending },
                EMPTY,
                b'3',
            ],
            "enable" if status == b'3' && previous != EMPTY => [EMPTY, EMPTY, previous, b'0'],
            "remove" => {
                save(i, INITIAL)?;
                for part in [b'a', b'b'] {
                    let name = file(i, part);
                    if kingy::read_file(&name, &mut [0]).is_some() {
                        kingy::delete(&name)?;
                    }
                }
                return Some(());
            }
            _ => return None,
        };
        save(i, next)
    })();
    String::from(if result.is_some() {
        r#"{"status":"saved for next boot"}"#
    } else {
        r#"{"error":"invalid transition or storage failure"}"#
    })
}

pub fn source(request: &[u8]) -> Option<String> {
    let args = checked(request)?;
    let i = slot(&args)?;
    let version = match args.get("version")?.as_str()? {
        "active" => 0,
        "previous" => 1,
        "pending" => 2,
        _ => return None,
    };
    let part = read(i)?[version];
    if part == EMPTY {
        return None;
    }
    let mut buf = vec![0; LIMIT];
    let n = kingy::read_file(&file(i, part), &mut buf)?;
    let saved = checked(buf.get(..n)?)?;
    let mut out = String::from(r#"{"source":"#);
    json::quote(&mut out, saved.get("source")?.as_str()?);
    out.push('}');
    Some(out)
}
