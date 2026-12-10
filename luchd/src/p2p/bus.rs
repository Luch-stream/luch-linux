//! The few D-Bus calls both backends make, against a service named at run time (the real one on the system bus, a
//! fake one on a test bus), and reading the values they answer.

use std::collections::HashMap;

use zbus::{
    zvariant::{DynamicType, ObjectPath, OwnedValue, Value},
    Connection, MatchRule, MessageStream,
};

#[derive(Clone)]
pub struct Bus {
    pub conn: Connection,
    pub dest: String,
}

/// A D-Bus error as "<name>: <text>", so a caller can tell AccessDenied from the rest.
pub fn err(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(name, text, _) => match text {
            Some(t) => format!("{name}: {t}"),
            None => name.to_string(),
        },
        e => e.to_string(),
    }
}

/// Whether the bus refused to pass our call (the service's policy), as against the service failing it.
pub fn denied(e: &str) -> bool {
    e.contains("AccessDenied")
}

impl Bus {
    pub fn new(conn: &Connection, dest: &str) -> Bus {
        Bus {
            conn: conn.clone(),
            dest: dest.to_string(),
        }
    }

    pub async fn call<B>(
        &self,
        path: &str,
        iface: &str,
        method: &str,
        body: &B,
    ) -> Result<zbus::Message, String>
    where
        B: serde::Serialize + DynamicType,
    {
        let p = ObjectPath::try_from(path).map_err(|e| e.to_string())?;
        self.conn
            .call_method(Some(self.dest.as_str()), p, Some(iface), method, body)
            .await
            .map_err(err)
    }

    pub async fn get(&self, path: &str, iface: &str, name: &str) -> Result<OwnedValue, String> {
        let v: OwnedValue = self
            .call(
                path,
                "org.freedesktop.DBus.Properties",
                "Get",
                &(iface, name),
            )
            .await?
            .body()
            .deserialize()
            .map_err(|e| e.to_string())?;
        owned(&v).ok_or_else(|| format!("{name}: an unreadable value"))
    }

    pub async fn get_all(
        &self,
        path: &str,
        iface: &str,
    ) -> Result<HashMap<String, OwnedValue>, String> {
        self.call(path, "org.freedesktop.DBus.Properties", "GetAll", &(iface,))
            .await?
            .body()
            .deserialize()
            .map_err(|e| e.to_string())
    }

    pub async fn set(
        &self,
        path: &str,
        iface: &str,
        name: &str,
        v: Value<'_>,
    ) -> Result<(), String> {
        self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "Set",
            &(iface, name, v),
        )
        .await
        .map(|_| ())
    }

    /// The signals of `iface` from this service on `path`, from now on.
    pub async fn signals(&self, path: &str, iface: &'static str) -> Result<MessageStream, String> {
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(self.dest.as_str())
            .and_then(|r| r.interface(iface))
            .and_then(|r| r.path(path))
            .map_err(err)?
            .build();
        MessageStream::for_match_rule(rule, &self.conn, Some(64))
            .await
            .map_err(err)
    }
}

impl Bus {
    /// Every `member` signal of `iface` from this service on objects under `namespace` (a peer's PropertiesChanged).
    pub async fn signals_under(
        &self,
        namespace: &str,
        iface: &'static str,
        member: &'static str,
    ) -> Result<MessageStream, String> {
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(self.dest.as_str())
            .and_then(|r| r.interface(iface))
            .and_then(|r| r.member(member))
            .and_then(|r| r.path_namespace(namespace))
            .map_err(err)?
            .build();
        MessageStream::for_match_rule(rule, &self.conn, Some(256))
            .await
            .map_err(err)
    }
}

// ---------- values ----------

/// The value inside any number of variants.
fn inner<'a>(v: &'a Value<'a>) -> &'a Value<'a> {
    match v {
        Value::Value(i) => inner(i),
        x => x,
    }
}

pub fn owned(v: &Value) -> Option<OwnedValue> {
    OwnedValue::try_from(inner(v)).ok()
}

pub fn string(v: &Value) -> Option<String> {
    match inner(v) {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.to_string()),
        _ => None,
    }
}

pub fn uint(v: &Value) -> Option<u32> {
    match inner(v) {
        Value::U8(n) => Some(*n as u32),
        Value::U16(n) => Some(*n as u32),
        Value::U32(n) => Some(*n),
        Value::I16(n) => u32::try_from(*n).ok(),
        Value::I32(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}

pub fn int(v: &Value) -> Option<i64> {
    match inner(v) {
        Value::I16(n) => Some(*n as i64),
        Value::I32(n) => Some(*n as i64),
        Value::I64(n) => Some(*n),
        other => uint(other).map(i64::from),
    }
}

pub fn bytes(v: &Value) -> Option<Vec<u8>> {
    match inner(v) {
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::U8(b) => Some(*b),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

pub fn paths(v: &Value) -> Vec<String> {
    match inner(v) {
        Value::Array(a) => a.iter().filter_map(string).collect(),
        _ => vec![],
    }
}

pub fn strings(v: &Value) -> Vec<String> {
    paths(v)
}

pub fn dict(v: &Value) -> HashMap<String, OwnedValue> {
    owned(v)
        .and_then(|o| HashMap::<String, OwnedValue>::try_from(o).ok())
        .unwrap_or_default()
}

/// A value from a property map, read with one of the functions above.
pub fn field<T>(
    m: &HashMap<String, OwnedValue>,
    k: &str,
    f: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    m.get(k).and_then(|v| f(v))
}

/// "aa:bb:cc:dd:ee:ff" from 6 bytes.
pub fn mac(b: &[u8]) -> Option<String> {
    (b.len() == 6 && b.iter().any(|x| *x != 0)).then(|| {
        b.iter()
            .map(|x| format!("{x:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    })
}
