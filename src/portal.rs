//! Zero-dependency XDG Desktop Portal FileChooser client over session D-Bus Unix socket.
//! Opens the native system file explorer without GTK, GLib, or extra crates.
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

pub enum PortalResult {
    Selected(PathBuf),
    Cancelled,
    Unavailable,
}

pub fn open_file(title: &str, accept_label: &str, current_dir: Option<&Path>) -> PortalResult {
    call_file_chooser(false, title, accept_label, current_dir, None).unwrap_or(PortalResult::Unavailable)
}

pub fn save_file(
    title: &str,
    accept_label: &str,
    current_dir: Option<&Path>,
    current_name: &str,
) -> PortalResult {
    call_file_chooser(true, title, accept_label, current_dir, Some(current_name))
        .unwrap_or(PortalResult::Unavailable)
}

fn dbus_socket_path() -> Option<PathBuf> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        for part in addr.split(';') {
            if let Some(rest) = part.strip_prefix("unix:") {
                for kv in rest.split(',') {
                    if let Some(p) = kv.strip_prefix("path=") {
                        return Some(PathBuf::from(md_wayland::percent_decode(p)));
                    }
                }
            }
        }
    }
    let uid = unsafe { libc::getuid() };
    let fallback = PathBuf::from(format!("/run/user/{uid}/bus"));
    fallback.exists().then_some(fallback)
}

fn call_file_chooser(
    save: bool,
    title: &str,
    accept_label: &str,
    current_dir: Option<&Path>,
    current_name: Option<&str>,
) -> io::Result<PortalResult> {
    let sock_path = dbus_socket_path().ok_or_else(|| io::Error::other("no dbus socket"))?;
    let mut stream = UnixStream::connect(sock_path)?;

    // SASL EXTERNAL authentication
    let uid_str = unsafe { libc::getuid() }.to_string();
    let uid_hex: String = uid_str.bytes().map(|b| format!("{b:02x}")).collect();
    stream.write_all(format!("\0AUTH EXTERNAL {uid_hex}\r\n").as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !line.starts_with("OK ") {
        return Err(io::Error::other("dbus auth failed"));
    }
    stream.write_all(b"BEGIN\r\n")?;
    stream.flush()?;

    // 1. Hello
    let hello = build_call(
        1,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        "",
        &[],
    );
    stream.write_all(&hello)?;
    stream.flush()?;

    let unique_name = loop {
        let msg = read_message(&mut reader)?;
        if msg.msg_type == 2 && msg.reply_serial == Some(1) {
            let mut cur = 0;
            break read_string(&msg.body, &mut cur)?;
        }
        if msg.msg_type == 3 && msg.reply_serial == Some(1) {
            return Err(io::Error::other("dbus Hello error"));
        }
    };

    let sender_token = unique_name.trim_start_matches(':').replace('.', "_");
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let handle_token = format!("mdzero_{}_{}", std::process::id(), seq);
    let req_path = format!("/org/freedesktop/portal/desktop/request/{sender_token}/{handle_token}");

    // 2. AddMatch for Request::Response
    let rule = format!(
        "type='signal',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.portal.Request',member='Response',path='{req_path}'"
    );
    let mut match_body = Vec::new();
    write_string(&mut match_body, &rule);
    let add_match = build_call(
        2,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
        "s",
        &match_body,
    );
    stream.write_all(&add_match)?;
    stream.flush()?;

    // 3. Call OpenFile / SaveFile
    let mut body = Vec::new();
    write_string(&mut body, ""); // parent_window
    write_string(&mut body, title);

    // a{sv} options
    let mut dict = Vec::new();
    write_dict_str(&mut dict, "handle_token", &handle_token);
    write_dict_str(&mut dict, "accept_label", accept_label);
    write_dict_bool(&mut dict, "modal", true);
    if let Some(name) = current_name {
        write_dict_str(&mut dict, "current_name", name);
    }
    if let Some(dir) = current_dir {
        if dir.is_dir() {
            let mut bytes = dir.as_os_str().as_encoded_bytes().to_vec();
            bytes.push(0);
            write_dict_bytes(&mut dict, "current_folder", &bytes);
        }
    }
    align(&mut body, 4);
    body.extend_from_slice(&(dict.len() as u32).to_le_bytes());
    align(&mut body, 8);
    body.extend_from_slice(&dict);

    let member = if save { "SaveFile" } else { "OpenFile" };
    let call = build_call(
        3,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
        member,
        "ssa{sv}",
        &body,
    );
    stream.write_all(&call)?;
    stream.flush()?;

    // 4. Wait for Request::Response signal (or error on serial 3)
    let mut actual_req_path = req_path;
    loop {
        let msg = read_message(&mut reader)?;
        if msg.msg_type == 3 && msg.reply_serial == Some(3) {
            return Err(io::Error::other("portal call failed"));
        }
        if msg.msg_type == 2 && msg.reply_serial == Some(3) {
            // Update expected request path from portal's returned handle
            let mut cur = 0;
            if let Ok(p) = read_string(&msg.body, &mut cur) {
                if !p.is_empty() {
                    actual_req_path = p;
                }
            }
            continue;
        }
        if msg.msg_type == 4
            && msg.member.as_deref() == Some("Response")
            && msg.path.as_deref() == Some(actual_req_path.as_str())
        {
            return parse_response(&msg.body);
        }
    }
}

fn parse_response(body: &[u8]) -> io::Result<PortalResult> {
    let mut cur = 0usize;
    let code = read_u32(body, &mut cur)?;
    if code != 0 {
        return Ok(PortalResult::Cancelled);
    }
    // Parse a{sv} looking for key "uris" -> variant "as"
    let dict_len = read_u32(body, &mut cur)? as usize;
    align_cur(&mut cur, 8);
    let dict_end = (cur + dict_len).min(body.len());
    while cur < dict_end {
        align_cur(&mut cur, 8);
        if cur >= dict_end {
            break;
        }
        let key = read_string(body, &mut cur)?;
        let sig = read_signature(body, &mut cur)?;
        if key == "uris" && sig == "as" {
            let arr_len = read_u32(body, &mut cur)? as usize;
            let arr_end = (cur + arr_len).min(dict_end);
            if cur < arr_end {
                let uri = read_string(body, &mut cur)?;
                if let Some(rest) = uri.strip_prefix("file://") {
                    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
                    return Ok(PortalResult::Selected(PathBuf::from(
                        md_wayland::percent_decode(path_part),
                    )));
                }
            }
            return Ok(PortalResult::Cancelled);
        }
        // Fallback: scan remaining bytes for file:// URI if another key came first
        if let Some(pos) = body[cur..dict_end].windows(7).position(|w| w == b"file://") {
            let start = cur + pos;
            let end = body[start..dict_end]
                .iter()
                .position(|&b| b == 0)
                .map(|o| start + o)
                .unwrap_or(dict_end);
            if let Ok(uri) = std::str::from_utf8(&body[start..end]) {
                let rest = uri.strip_prefix("file://").unwrap_or(uri);
                let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
                return Ok(PortalResult::Selected(PathBuf::from(
                    md_wayland::percent_decode(path_part),
                )));
            }
        }
        break;
    }
    Ok(PortalResult::Cancelled)
}

struct DbusMsg {
    msg_type: u8,
    reply_serial: Option<u32>,
    path: Option<String>,
    member: Option<String>,
    body: Vec<u8>,
}

fn read_message(r: &mut impl Read) -> io::Result<DbusMsg> {
    let mut fixed = [0u8; 16];
    r.read_exact(&mut fixed)?;
    let msg_type = fixed[1];
    let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
    let fields_len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
    let pad = (8 - (fields_len % 8)) % 8;

    let mut fields = vec![0u8; fields_len + pad];
    r.read_exact(&mut fields)?;
    let mut body = vec![0u8; body_len];
    r.read_exact(&mut body)?;

    let mut reply_serial = None;
    let mut path = None;
    let mut member = None;

    let mut cur = 0;
    while cur < fields_len {
        align_cur(&mut cur, 8);
        if cur >= fields_len {
            break;
        }
        let code = fields[cur];
        cur += 1;
        let sig = read_signature(&fields, &mut cur)?;
        match (code, sig.as_str()) {
            (1, "o") => path = Some(read_string(&fields, &mut cur)?),
            (3, "s") => member = Some(read_string(&fields, &mut cur)?),
            (5, "u") => reply_serial = Some(read_u32(&fields, &mut cur)?),
            (_, "s" | "o") => {
                let _ = read_string(&fields, &mut cur)?;
            }
            (_, "g") => {
                let _ = read_signature(&fields, &mut cur)?;
            }
            (_, "u") => {
                let _ = read_u32(&fields, &mut cur)?;
            }
            _ => break,
        }
    }

    Ok(DbusMsg {
        msg_type,
        reply_serial,
        path,
        member,
        body,
    })
}

fn build_call(
    serial: u32,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    sig: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    write_hdr_field(&mut fields, 1, "o", path);
    write_hdr_field(&mut fields, 2, "s", iface);
    write_hdr_field(&mut fields, 3, "s", member);
    write_hdr_field(&mut fields, 6, "s", dest);
    if !sig.is_empty() {
        align(&mut fields, 8);
        fields.push(8);
        write_signature(&mut fields, "g");
        write_signature(&mut fields, sig);
    }

    let mut msg = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    msg.extend_from_slice(&[b'l', 1, 0, 1]);
    msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    msg.extend_from_slice(&fields);
    align(&mut msg, 8);
    msg.extend_from_slice(body);
    msg
}

fn align(buf: &mut Vec<u8>, n: usize) {
    let rem = buf.len() % n;
    if rem != 0 {
        buf.resize(buf.len() + (n - rem), 0);
    }
}

fn align_cur(cur: &mut usize, n: usize) {
    let rem = *cur % n;
    if rem != 0 {
        *cur += n - rem;
    }
}

fn write_string(buf: &mut Vec<u8>, s: &str) {
    align(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_signature(buf: &mut Vec<u8>, s: &str) {
    buf.push(s.len() as u8);
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_hdr_field(buf: &mut Vec<u8>, code: u8, sig: &str, val: &str) {
    align(buf, 8);
    buf.push(code);
    write_signature(buf, sig);
    write_string(buf, val);
}

fn write_dict_str(buf: &mut Vec<u8>, key: &str, val: &str) {
    align(buf, 8);
    write_string(buf, key);
    write_signature(buf, "s");
    write_string(buf, val);
}

fn write_dict_bool(buf: &mut Vec<u8>, key: &str, val: bool) {
    align(buf, 8);
    write_string(buf, key);
    write_signature(buf, "b");
    align(buf, 4);
    buf.extend_from_slice(&(u32::from(val)).to_le_bytes());
}

fn write_dict_bytes(buf: &mut Vec<u8>, key: &str, val: &[u8]) {
    align(buf, 8);
    write_string(buf, key);
    write_signature(buf, "ay");
    align(buf, 4);
    buf.extend_from_slice(&(val.len() as u32).to_le_bytes());
    buf.extend_from_slice(val);
}

fn read_u32(buf: &[u8], cur: &mut usize) -> io::Result<u32> {
    align_cur(cur, 4);
    if *cur + 4 > buf.len() {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let v = u32::from_le_bytes(buf[*cur..*cur + 4].try_into().unwrap());
    *cur += 4;
    Ok(v)
}

fn read_string(buf: &[u8], cur: &mut usize) -> io::Result<String> {
    let len = read_u32(buf, cur)? as usize;
    if *cur + len + 1 > buf.len() {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let s = String::from_utf8_lossy(&buf[*cur..*cur + len]).into_owned();
    *cur += len + 1;
    Ok(s)
}

fn read_signature(buf: &[u8], cur: &mut usize) -> io::Result<String> {
    if *cur >= buf.len() {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let len = buf[*cur] as usize;
    *cur += 1;
    if *cur + len + 1 > buf.len() {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let s = String::from_utf8_lossy(&buf[*cur..*cur + len]).into_owned();
    *cur += len + 1;
    Ok(s)
}
