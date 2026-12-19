//! `luchctl car`: the experimental car output (luchd's dev.luch.Car1, docs/car.md).

use serde_json::Value;

#[zbus::proxy(
    interface = "dev.luch.Car1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1"
)]
trait Car1 {
    #[zbus(property)]
    fn state(&self) -> zbus::Result<String>;
    fn enable(&self, accept_experimental: bool, options: &str) -> zbus::Result<()>;
    fn disable(&self) -> zbus::Result<()>;
    fn connect_tcp(&self, address: &str) -> zbus::Result<()>;
    fn show_screen(&self) -> zbus::Result<()>;
    fn show_dashboard(&self) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
    fn records(&self) -> zbus::Result<String>;
}

pub const USAGE: &str = "luchctl car                      what the car output does
luchctl car on --accept-experimental   turn it on (an experiment: every connection is recorded in detail
                                        on this computer, sent only with \"Report a problem\")
luchctl car on [--wireless on|off] [--usb on|off]
luchctl car off
luchctl car connect HOST:PORT    a head unit over TCP (linauto-hu-sim, or one on the network)
luchctl car screen | dashboard   this computer's screen on the car (parked only), or Luch's car screen
luchctl car stop                 end the connection
luchctl car records              the last connections' records";

fn err(e: zbus::Error) -> String {
    match &e {
        zbus::Error::MethodError(name, Some(detail), _)
            if !name.as_str().contains("ServiceUnknown") =>
        {
            detail.clone()
        }
        zbus::Error::MethodError(name, _, _) if name.as_str().contains("UnknownInterface") => {
            "this luchd has no car output (update it)".into()
        }
        _ => format!("{e} (is luchd running? `systemctl --user start luchd`)"),
    }
}

fn show(v: &Value) -> String {
    let mut out = Vec::new();
    let on = v["enabled"] == true;
    out.push(format!(
        "car output: {} (experimental{})",
        v["state"].as_str().unwrap_or("?"),
        if v["accepted"] == true {
            ", accepted"
        } else {
            ", not accepted yet"
        }
    ));
    if on {
        out.push(format!(
            "ways: wireless {}, USB {}",
            if v["wireless"] == true { "on" } else { "off" },
            if v["usb"] == true { "on" } else { "off" }
        ));
    }
    if let Some(car) = v["car"].as_str() {
        out.push(format!(
            "car: {car} over {}, showing {}{}",
            v["transport"].as_str().unwrap_or("?"),
            v["showing"].as_str().unwrap_or("?"),
            if v["driving"] == true {
                " (moving: no screen)"
            } else {
                ""
            }
        ));
    }
    if let Some(b) = v["bluetooth"].as_str().filter(|b| !b.is_empty()) {
        out.push(format!("Bluetooth: {b}"));
    }
    let udc = v["usb_controllers"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    out.push(format!(
        "USB: {}",
        match (udc, v["usb_service"] == true) {
            (0, _) =>
                "this computer's USB ports cannot be a device: no car by wire here".to_string(),
            (_, false) =>
                "a USB device controller is there; linauto-usbd is not running".to_string(),
            (_, true) => "waiting through linauto-usbd".to_string(),
        }
    ));
    if let Some(l) = v["last"].as_object() {
        out.push(format!(
            "last connection: {} over {}, reached {}{}",
            l.get("started").and_then(Value::as_str).unwrap_or("?"),
            l.get("transport").and_then(Value::as_str).unwrap_or("?"),
            l.get("stage").and_then(Value::as_str).unwrap_or("?"),
            l.get("error")
                .and_then(Value::as_str)
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        ));
    }
    if let Some(r) = v["records"].as_str() {
        out.push(format!("records: {r}"));
    }
    out.join("\n")
}

pub async fn run(args: &[String]) -> Result<String, String> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| e.to_string())?;
    let p = Car1Proxy::new(&conn).await.map_err(err)?;
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let state = || async {
        p.state()
            .await
            .map_err(err)
            .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
    };
    match a.as_slice() {
        [] => Ok(show(&state().await?)),
        ["on", rest @ ..] => {
            let accept = rest.contains(&"--accept-experimental");
            let mut o = serde_json::json!({});
            let mut it = rest.iter();
            while let Some(x) = it.next() {
                match *x {
                    "--wireless" | "--usb" => {
                        let v = it.next().ok_or(format!("{x} on|off"))?;
                        o[&x[2..]] = (*v == "on").into();
                    }
                    "--accept-experimental" => {}
                    other => return Err(format!("unknown option {other}\n{USAGE}")),
                }
            }
            p.enable(accept, &o.to_string()).await.map_err(err)?;
            Ok(show(&state().await?))
        }
        ["off"] => {
            p.disable().await.map_err(err)?;
            Ok("car output off".into())
        }
        ["connect", address] => {
            p.connect_tcp(address).await.map_err(err)?;
            Ok(format!("connecting to the head unit at {address}"))
        }
        ["screen"] => p
            .show_screen()
            .await
            .map_err(err)
            .map(|_| "the screen, where the car is parked".into()),
        ["dashboard"] => p
            .show_dashboard()
            .await
            .map_err(err)
            .map(|_| "Luch's car screen".into()),
        ["stop"] => p.stop().await.map_err(err).map(|_| "ended".into()),
        ["records"] => {
            let r: Value = serde_json::from_str(&p.records().await.map_err(err)?)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&r).unwrap_or_default())
        }
        _ => Err(USAGE.into()),
    }
}
