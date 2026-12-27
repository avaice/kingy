#![no_std]
#![no_main]
extern crate alloc;

use ai::json::{self, Value};
use alloc::{format, string::String};
use core::fmt::Write;
use i3engine_js::Vm;
#[path = "../../../shared/driver_profile.rs"]
mod profile;
mod store;
use store::{install as install_driver, list as list_drivers, manage as manage_driver};

kingy::app! {
    type: service,
    visible: false,
    name: { en: "Drivers", ja: "ドライバ" },
    connectors: [
        configure, validate, activate, stream,
        list_hid: { permissions: [], description: "List observed USB HID interfaces and descriptor prefixes in hex. Protocol 1 is keyboard and 2 is mouse. No input data.", parameters: r#"{"type":"object","properties":{}}"# },
        driver_source: { permissions: [Read], description: "Read saved JavaScript source by slot, for debugging a driver.", parameters: r#"{"type":"object","properties":{"slot":{"type":"integer","minimum":0,"maximum":7},"version":{"enum":["active","pending","previous"]}},"required":["slot","version"]}"# },
        driver_sdk: { permissions: [], description: "Get JS driver APIs, field formats and examples before authoring a driver.", parameters: r#"{"type":"object","properties":{}}"# },
        list_drivers: { permissions: [Read], description: "List installed user drivers, pending changes and rollback status by slot.", parameters: r#"{"type":"object","properties":{}}"# },
        install_driver: { permissions: [Read, Write], description: "Validate and stage a JS driver for next boot. Use driver_sdk for supported return values.", parameters: r#"{"type":"object","properties":{"slot":{"type":"integer","minimum":0,"maximum":7},"source":{"type":"string","maxLength":32768}},"required":["slot","source"]}"# },
        manage_driver: { permissions: [Read, Write], description: "Change a saved driver for next boot. Rollback cancels pending changes first.", parameters: r#"{"type":"object","properties":{"slot":{"type":"integer","minimum":0,"maximum":7},"action":{"enum":["enable","disable","rollback","remove"]}},"required":["slot","action"]}"# },
        list_devices: { permissions: [], description: "List PCI devices at boot. IDs, class and revision are decimal.", parameters: r#"{"type":"object","properties":{}}"#, label: { en: "List PCI devices|Listed PCI devices|Could not list PCI devices", ja: "PCI 機器を調べます|PCI 機器を調べました|PCI 機器を取得できませんでした" } },
        test_driver: { permissions: [], description: "Run a JS driver probe in isolation. No hardware writes. Return JSON data synchronously.", parameters: r#"{"type":"object","properties":{"source":{"type":"string","description":"Function body: devices (vendor, device, class, revision), wifi.devices, display.devices, wifi.beacon(bytes), display.timings(bytes), replay(trace, run)."}},"required":["source"]}"#, label: { en: "Test driver|Tested driver|Driver test failed", ja: "ドライバを試験します|ドライバを試験しました|試験に失敗しました" } }
    ],
}

#[unsafe(no_mangle)]
fn main() {}

fn inventory() -> Option<String> {
    let mut records = [[0; 8]; 256];
    let mut out = String::from("[");
    for (i, r) in kingy::driver_trial(&mut records)?.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let vendor = u16::from_le_bytes([r[0], r[1]]);
        let device = u16::from_le_bytes([r[2], r[3]]);
        let class = u32::from_le_bytes([r[5], r[6], r[7], 0]);
        write!(
            out,
            r#"{{"vendor":{vendor},"device":{device},"class":{class},"revision":{}}}"#,
            r[4]
        )
        .ok()?;
    }
    out.push(']');
    Some(out)
}

fn driver_source(request: &[u8]) -> String {
    store::source(request).unwrap_or_else(|| String::from(r#"{"error":"version unavailable"}"#))
}
fn list_hid(_: &[u8]) -> String {
    let mut buf = [[0; 268]; 32];
    let records = kingy::hid_info(&mut buf).unwrap_or_default();
    let mut out = String::from("[");
    for (i, r) in records.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let word = |at: usize| u16::from_le_bytes([r[at], r[at + 1]]);
        write!(out,r#"{{"vendor":{},"product":{},"interface":{},"protocol":{},"endpoint":{},"interval":{},"maxPacket":{},"descriptorHex":""#,word(0),word(2),r[4],r[5],r[6],r[7],word(8)).unwrap();
        for b in r[12..].iter().take(word(10) as usize) {
            write!(out, "{b:02x}").unwrap();
        }
        out.push_str("\"}");
    }
    out.push(']');
    out
}
fn list_devices(_: &[u8]) -> String {
    inventory().unwrap_or_else(|| String::from(r#"{"error":"inventory unavailable"}"#))
}

const SDK: &str = concat!(
    include_str!("sdk.js"),
    include_str!("wifi.js"),
    include_str!("display.js"),
    include_str!("profile.js")
);

fn test_driver(request: &[u8]) -> String {
    let Some(devices) = inventory() else {
        return String::from(r#"{"error":"sandbox unavailable"}"#);
    };
    if request.len() > 65536 {
        return String::from(r#"{"error":"request too large"}"#);
    }
    let args = core::str::from_utf8(request).ok().and_then(Value::parse);
    let Some(source) = args
        .as_ref()
        .and_then(|a| a.get("source"))
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 32768)
    else {
        return String::from(r#"{"error":"expected source up to 32768 bytes"}"#);
    };
    let script = format!(
        "'use strict';\nconst devices = {devices};\n{}\nconst result = (function(){{\n{source}\n}})();\nif (result instanceof Promise) throw TypeError('expected synchronous result');\nJSON.stringify(result)",
        SDK
    );
    let mut vm = Vm::new(16 << 20);
    let result = match vm.eval_script(&script, "driver.js") {
        Ok(v) if vm.is_string(v) => vm.to_rust(v),
        Ok(_) => return String::from(r#"{"error":"expected JSON result"}"#),
        Err(e) => {
            let mut out = String::from("{\"error\":");
            json::quote(&mut out, &e);
            out.push('}');
            return out;
        }
    };
    if result.len() > 16384 || Value::parse(&result).is_none() {
        return String::from(r#"{"error":"invalid or oversized result"}"#);
    }
    format!(r#"{{"result":{result}}}"#)
}

// 起動時は同梱のコードだけを実行する。コネクタを直接呼んでも DRIVER_SETUP は使えない。
fn configure(request: &[u8]) -> &'static str {
    let Some(devices) = inventory() else {
        return "inventory";
    };
    let mut vm = Vm::new(16 << 20);
    let global = vm.global;
    i3engine_js::builtins::method(&mut vm, global, "setup", 6, |vm, _, args| {
        let mut words = [0; 6];
        for (word, v) in words.iter_mut().zip(args) {
            *word = vm.to_uint32(*v)? as u64;
        }
        Ok(vm.number(kingy::driver_setup(words).map_or(-1., |n| n as f64)))
    });
    if let [kind @ (70 | 71), action @ 0..=2, retries @ 1..=4] = request {
        if kingy::driver_setup([99, 0, 0, 0, 0, 0]) != Some(*kind as u64) {
            return "denied";
        }
        let (source, station) = if *kind == 70 {
            (include_str!("../../../drivers/js/ath5k.js"), "arStation")
        } else {
            (
                include_str!("../../../drivers/js/iwlwifi.js"),
                "intelStation",
            )
        };
        let script = format!(
            "'use strict';\n{}\n{source}\nstation({action},{retries},setup,{station});",
            include_str!("../../../drivers/js/station.js")
        );
        return if vm.eval_script(&script, "station.js").is_ok() {
            "ok"
        } else {
            "error"
        };
    }
    macro_rules! probe {
        ($file:literal, $name:literal) => {
            (
                include_str!(concat!("../../../drivers/js/", $file, ".js")),
                $name,
            )
        };
    }
    let (body, name) = match request {
        [1] => probe!("thinkpad", "thinkpad"),
        [3] => probe!("intel_panel", "intelPanel"),
        [20] => probe!("ac97", "ac97"),
        [30] => probe!("e1000", "e1000"),
        [40] => probe!("e100", "e100"),
        [50] => probe!("macbook", "macbook"),
        [55] => probe!("macbook_spi", "macbookSpi"),
        [60] => probe!("hda", "hda"),
        [70] => probe!("ath5k", "ath5k"),
        [71] => probe!("iwlwifi", "iwlwifi"),
        _ => return "invalid",
    };
    if kingy::driver_setup([99, 0, 0, 0, 0, 0]) != Some(request[0] as u64) {
        return "denied";
    }
    let library = if matches!(request[0], 30 | 40) {
        include_str!("../../../drivers/js/ethernet.js")
    } else if matches!(request[0], 50 | 55) {
        include_str!("../../../drivers/js/hid.js")
    } else if request[0] == 70 {
        concat!(
            include_str!("../../../drivers/js/radio.js"),
            include_str!("../../../drivers/js/rf.js")
        )
    } else if request[0] == 71 {
        include_str!("../../../drivers/js/radio.js")
    } else {
        ""
    };
    let script = format!(
        "'use strict'; const devices = {devices};\n{library}\n{body}\ndevices.some((d,index)=>{name}({{...d,index}},setup));"
    );
    if vm.eval_script(&script, "configure.js").is_ok() {
        "ok"
    } else {
        "error"
    }
}

fn driver_sdk(_: &[u8]) -> &'static str {
    include_str!("sdk.txt")
}

fn evaluate(request: &[u8]) -> Result<profile::Profile, String> {
    let reply = test_driver(request);
    let Some(json) = Value::parse(&reply) else {
        return Err(String::from(r#"{"error":"bad reply"}"#));
    };
    let Some(result) = json.get("result") else {
        return Err(reply);
    };
    let mut words = [0; profile::WORDS];
    let items = result.items();
    if matches!(items.len(), 6 | 17 | 20) {
        for (word, v) in words.iter_mut().zip(items) {
            let n = v.as_f64().unwrap_or(-1.);
            if n != n as u16 as f64 {
                return Err(String::from(
                    r#"{"error":"expected unsigned 16-bit values"}"#,
                ));
            }
            *word = n as u16;
        }
        let p = profile::Profile(words);
        if matches!((words[0], items.len()), (1, 17) | (2 | 3, 20) | (4 | 5, 6)) && p.valid() {
            return Ok(p);
        }
    }
    Err(String::from(
        r#"{"error":"invalid driver output; see driver_sdk"}"#,
    ))
}
fn validate(request: &[u8]) -> String {
    evaluate(request)
        .map(|_| String::from("ok"))
        .unwrap_or_else(|e| e)
}
fn activate(request: &[u8]) -> [u8; profile::SIZE] {
    let mut out = [0; profile::SIZE];
    if let Ok(p) = evaluate(request) {
        for (chunk, n) in out.chunks_exact_mut(2).zip(p.0) {
            chunk.copy_from_slice(&n.to_le_bytes());
        }
    }
    out
}

// setup は JS に公開しない。ホストだけが、1 レポートにつき 1 回の応答を渡す。
fn stream(request: &[u8]) -> &'static str {
    if pointer_loop(request).is_some() {
        "ok"
    } else {
        "invalid report"
    }
}

fn pointer_loop(request: &[u8]) -> Option<()> {
    use i3engine_js::Value as Js;
    let devices = inventory()?;
    let args = Value::parse(core::str::from_utf8(request).ok()?)?;
    let source = args.get("source")?.as_str().filter(|s| s.len() <= 32768)?;
    let script = format!(
        "'use strict';\nconst devices={devices};\n{SDK}\n(function(){{\n{source}\n}})();\nonPointer"
    );
    let mut vm = Vm::new(16 << 20);
    let decode = vm.eval_script(&script, "mouse.js").ok()?;
    if !vm.is_callable(decode) {
        return None;
    }
    let handler = vm.persist(decode);
    let mut bytes = [Js::UNDEFINED; 64];
    loop {
        let n = kingy::driver_setup([200, 0, 0, 0, 0, 0])? as usize;
        if n == 0 {
            return Some(());
        }
        for (index, chunk) in bytes.get_mut(..n)?.chunks_mut(4).enumerate() {
            let word = kingy::driver_setup([201, index as u64, 0, 0, 0, 0])? as u32;
            for (out, b) in chunk.iter_mut().zip(word.to_le_bytes()) {
                *out = vm.number(b as f64);
            }
        }
        let report = vm.array_from(&bytes[..n]);
        let result = vm
            .call(vm.persistent[handler], Js::UNDEFINED, &[report])
            .ok()?;
        if !vm.is_string(result) {
            return None;
        }
        let text = vm.to_rust(result);
        let mut response = [202, 0, 0, 0, 0, 0];
        if text != "null" {
            let value = Value::parse(&text)?;
            if value.items().len() != 4 {
                return None;
            }
            for (out, v) in response[1..5].iter_mut().zip(value.items()) {
                let n = v.as_f64()?;
                if n != n as i16 as f64 {
                    return None;
                }
                *out = n as i16 as u16 as u64;
            }
            response[5] = 1;
        }
        kingy::driver_setup(response)?;
    }
}
