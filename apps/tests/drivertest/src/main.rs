#![no_std]
#![no_main]
extern crate alloc;
kingy::app! { type: app, permissions: [Read,Write,External], connectors: [limits, exhaust] }

// JS の API に頼らず、サービスから直接システムコールを試す。
fn limits(_: &[u8]) -> &'static str {
    let mut devices = [[0; 8]; 256];
    let mut buf = [0; 64];
    if kingy::driver_trial(&mut devices).is_none()
        || kingy::driver_trial(&mut devices).is_some()
        || kingy::driver_setup([99, 0, 0, 0, 0, 0]).is_some()
        || kingy::app_name(&mut buf).is_some()
        || kingy::call("driverhost.list_devices", b"{}", &mut buf).is_some()
        || kingy::read_file("config.txt", &mut buf).is_some()
        || kingy::grow(4096).is_none()
        || kingy::grow(32 << 20).is_some()
    {
        return "failed";
    }
    "ok"
}

fn exhaust(_: &[u8]) -> &'static str {
    let mut devices = [[0; 8]; 256];
    if kingy::driver_trial(&mut devices).is_none() {
        return "no trial";
    }
    let len = (32 << 20) + 4096;
    let Some(start) = kingy::reserve(len) else {
        return "no reservation";
    };
    for offset in (0..len).step_by(4096) {
        unsafe { ((start + offset) as *mut u8).write_volatile(1) };
    }
    "over limit"
}

#[unsafe(no_mangle)]
fn main() {
    let mut tools = [0; kingy::TOOL_SIZE * 64];
    for name in [
        "list_devices",
        "list_hid",
        "driver_sdk",
        "list_drivers",
        "driver_source",
        "install_driver",
        "manage_driver",
        "test_driver",
    ] {
        if !kingy::tools(&mut tools).any(|t| {
            t.app == "driverhost"
                && t.name == name
                && t.permissions
                    == match name {
                        "list_drivers" | "driver_source" => kingy::Permission::Read as u8,
                        "install_driver" | "manage_driver" => {
                            kingy::Permission::Read as u8 | kingy::Permission::Write as u8
                        }
                        _ => 0,
                    }
                && t.parameters.ends_with('}')
        }) {
            kingy::log("test fail: missing driver tool");
            kingy::pause();
        }
    }
    let mut buf = [0; 2048];
    for (name, expected) in [
        ("drivertest.limits", "ok"),
        ("drivertest.exhaust", r#"{"error":"memory limit"}"#),
    ] {
        let n = kingy::call(name, b"", &mut buf).unwrap_or(0);
        if buf.get(..n) != Some(expected.as_bytes()) {
            kingy::log(name);
            kingy::log("test fail: sandbox");
            kingy::pause();
        }
    }
    if kingy::call("driverhost.list_devices", b"{}", &mut buf).is_none() || !buf.starts_with(b"[{")
    {
        kingy::log("test fail: inventory");
        kingy::pause();
    }
    if kingy::call("driverhost.list_hid", b"{}", &mut buf).is_none()
        || !buf.starts_with(br#"[{"vendor":"#)
    {
        kingy::log("test fail: missing USB devices");
        kingy::pause();
    }
    // QEMU に AX200 はないので、接続時のファームウェア命令を同じ JS エンジンで検査する。
    let station = concat!(
        include_str!("../../../../drivers/js/station.js"),
        include_str!("../../../../drivers/js/iwlwifi.js"),
        include_str!("../../../../drivers/js/test_station.js"),
        "return checkStation(6,0) && checkStation(36,1);",
    );
    let rf = concat!(
        include_str!("../../../../drivers/js/rf.js"),
        include_str!("../../../../drivers/js/test_rf.js"),
        "return checkRadioBanks();",
    );
    for script in [station, rf] {
        let request = alloc::format!(r#"{{"source":{:?}}}"#, script);
        let n = kingy::call("driverhost.test_driver", request.as_bytes(), &mut buf).unwrap_or(0);
        if buf.get(..n) != Some(br#"{"result":true}"#) {
            kingy::log(core::str::from_utf8(&buf[..n.min(buf.len())]).unwrap_or("invalid result"));
            kingy::log("test fail: radio commands");
            kingy::pause();
        }
    }
    for source in [
        r#"{"source":"return ("}"#,
        r#"{"source":"throw Error('failed')"}"#,
        r#"{"source":"return replay([], r=>r.read32(0))"}"#,
        r#"{"source":"return display.timings(new Uint8Array(128))"}"#,
        r#"{"source":"return wifi.beacon(new Uint8Array([128]))"}"#,
        r#"{"source":"return 'x'.repeat(16385)"}"#,
    ] {
        if kingy::call("driverhost.test_driver", source.as_bytes(), &mut buf).is_none()
            || !buf.starts_with(br#"{"error":"#)
        {
            kingy::log(source);
            kingy::log("test fail: bad trial accepted");
            kingy::pause();
        }
    }
    for (request, expected) in [
        (
            r#"{"source":"return devices.length > 0 && display.devices.length > 0;"}"#,
            r#"{"result":true}"#,
        ),
        (
            r#"{"source":"return replay([['read',4,2],['write',8,3]], r => {const n=r.read32(4);r.write32(8,n+1);return n})"}"#,
            r#"{"result":2}"#,
        ),
        (
            r#"{"source":"const f=new Uint8Array(42);f[0]=128;f.set([0,1,65,3,1,6],36);return wifi.beacon(f).channel"}"#,
            r#"{"result":6}"#,
        ),
        (
            r#"{"source":"const e=new Uint8Array(128);e.fill(255,1,7);e.set([2,58,128,24,113,56,45,64],54);e[127]=-e.reduce((a,b)=>a+b);return display.timings(e)[0].frameHz"}"#,
            r#"{"result":60}"#,
        ),
        (
            r#"{"source":"hid.pointer(1,2,0,0,b=>({buttons:b[0],dx:b[1],dy:-b[2]}));return hid.decode([1,9,4])"}"#,
            r#"{"result":[1,9,-4,0]}"#,
        ),
        (r#"{"source":"while(true){}"}"#, r#"{"error":"timeout"}"#),
        (
            r#"{"source":"return typeof kingy + typeof fetch + typeof setup;"}"#,
            r#"{"result":"undefinedundefinedundefined"}"#,
        ),
    ] {
        let n = kingy::call("driverhost.test_driver", request.as_bytes(), &mut buf).unwrap_or(0);
        if buf.get(..n) != Some(expected.as_bytes()) {
            kingy::log(core::str::from_utf8(&buf[..n.min(buf.len())]).unwrap_or("invalid"));
            kingy::log("test fail: driver");
            kingy::pause();
        }
    }
    let mouse =
        br#"{"slot":0,"source":"return hid.mouse(0x627,1,0,0,{x:[8,8],y:[16,8],left:[0,1]})"}"#;
    let install = "driverhost.install_driver";
    let manage = "driverhost.manage_driver";
    for (name, request, expected) in [
        (
            install,
            br#"{"slot":8,"source":"return 42"}"#.as_slice(),
            "error",
        ),
        (
            install,
            br#"{"slot":0,"source":"return hid.mouse(1,1,0,1,{x:[0,8],y:[8,8]})"}"#,
            "error",
        ),
        (
            install,
            br#"{"slot":0,"source":"return audio.gain(devices[0], x=>1-x)"}"#,
            "error",
        ),
        (install, mouse, "pending reboot"),
        (
            "driverhost.driver_source",
            br#"{"slot":0,"version":"pending"}"#,
            "return hid.mouse(",
        ),
        (
            manage,
            br#"{"slot":0,"action":"disable"}"#,
            "saved for next boot",
        ),
        ("driverhost.list_drivers", b"{}", "disabled"),
        (
            manage,
            br#"{"slot":0,"action":"enable"}"#,
            "saved for next boot",
        ),
        (
            manage,
            br#"{"slot":0,"action":"rollback"}"#,
            "saved for next boot",
        ),
        (
            manage,
            br#"{"slot":0,"action":"remove"}"#,
            "saved for next boot",
        ),
        (install, mouse, "pending reboot"),
        (
            "driverhost.driver_source",
            br#"{"slot":0,"version":"pending"}"#,
            "return hid.mouse(",
        ),
    ] {
        let n = kingy::call(name, request, &mut buf).unwrap_or(0);
        let response = core::str::from_utf8(&buf[..n.min(buf.len())]).unwrap_or("");
        if !response.contains(expected) {
            kingy::log(name);
            kingy::log(response);
            kingy::log("test fail: driver storage");
            kingy::pause();
        }
    }
    if kingy::read_file("appdata/driverhost/0a.json", &mut buf) != Some(mouse.len())
        || &buf[..mouse.len()] != mouse
        || kingy::read_file("appdata/driverhost/0s.json", &mut buf) != Some(4)
        || &buf[..4] != b"--a0"
    {
        kingy::log("test fail: saved bytes");
        kingy::pause();
    }
    // 試験が失敗した後にも、実際の音声リングと LAN の送受信が動き続ける。
    let mut info = [0; 256];
    let system = kingy::system_info(&mut info);
    if system.sound.is_empty() || kingy::audio_write(&[0; 8192]) != Some(8192) {
        kingy::log("test fail: audio write");
        kingy::pause();
    }
    let deadline = kingy::ticks() + 2 * kingy::ticks_per_second();
    while kingy::audio_queued().is_some_and(|n| n > 0) && kingy::ticks() < deadline {
        kingy::wait(20);
    }
    if kingy::audio_queued() != Some(0) {
        kingy::log("test fail: audio position");
        kingy::pause();
    }
    // 空の名前で DHCP だけ起動。外の DNS サーバーの応答には依存しない。
    let _ = kingy::dns_try_resolve(b"");
    let deadline = kingy::ticks() + 5 * kingy::ticks_per_second();
    while kingy::ticks() < deadline {
        if !kingy::system_info(&mut info).ip.is_empty() {
            break;
        }
        kingy::wait(50);
    }
    if !kingy::system_info(&mut info).ip.starts_with("10.0.2.") {
        kingy::log("test fail: DHCP");
        kingy::pause();
    }
    kingy::log("test ok");
    kingy::pause();
}
