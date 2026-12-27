#![no_std]
#![no_main]
extern crate alloc;

use ai::json::{self, Value};
use alloc::{format, string::String};
use core::fmt::Write;
use i3engine_js::Vm;

kingy::app! {
    type: service,
    visible: false,
    name: { en: "Driver tests", ja: "ドライバ試験" },
    connectors: [
        configure,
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

fn list_devices(_: &[u8]) -> String {
    inventory().unwrap_or_else(|| String::from(r#"{"error":"inventory unavailable"}"#))
}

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
        concat!(
            include_str!("sdk.js"),
            include_str!("wifi.js"),
            include_str!("display.js")
        )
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
    let probes = if request == b"installer" {
        "macbookSpi"
    } else {
        "thinkpad,intelPanel,macbook,macbookSpi,ac97,hda,e1000,e100"
    };
    let script = format!(
        "'use strict'; const devices = {devices};\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\nfor(const probe of [{probes}]) devices.some((d,index)=>probe({{...d,index}},setup));",
        include_str!("../../../drivers/js/thinkpad.js"),
        include_str!("../../../drivers/js/intel_panel.js"),
        include_str!("../../../drivers/js/ac97.js"),
        include_str!("../../../drivers/js/e1000.js"),
        include_str!("../../../drivers/js/e100.js"),
        include_str!("../../../drivers/js/macbook.js"),
        include_str!("../../../drivers/js/macbook_spi.js"),
        include_str!("../../../drivers/js/hda.js")
    );
    if vm.eval_script(&script, "configure.js").is_ok() {
        "ok"
    } else {
        "error"
    }
}
