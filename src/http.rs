use std::ffi::c_void;

use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

pub struct Response {
    pub status: u32,
    pub body: Vec<u8>,
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn get(host: &str, path: &str, headers: &[(&str, String)]) -> Result<Response, String> {
    request("GET", host, path, headers, &[])
}

pub fn post_json(host: &str, path: &str, headers: &[(&str, String)], body: &[u8]) -> Result<Response, String> {
    let mut h: Vec<(&str, String)> = headers.to_vec();
    h.push(("Content-Type", "application/json".to_string()));
    request("POST", host, path, &h, body)
}

fn request(method: &str, host: &str, path: &str, headers: &[(&str, String)], body: &[u8]) -> Result<Response, String> {
    unsafe {
        let session = Handle(WinHttpOpen(
            w!("AgentMeter/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err("WinHttpOpen".into());
        }
        let _ = WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 8000);
        let host_w = wide(host);
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0));
        if conn.0.is_null() {
            return Err("WinHttpConnect".into());
        }
        let path_w = wide(path);
        let method_w = wide(method);
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err("WinHttpOpenRequest".into());
        }
        let mut hdr = String::new();
        for (k, v) in headers {
            hdr.push_str(&format!("{k}: {v}\r\n"));
        }
        let hdr_w: Vec<u16> = hdr.encode_utf16().collect();
        WinHttpAddRequestHeaders(req.0, &hdr_w, WINHTTP_ADDREQ_FLAG_ADD).map_err(|e| e.to_string())?;
        let (opt, olen) = if body.is_empty() { (None, 0u32) } else { (Some(body.as_ptr() as *const c_void), body.len() as u32) };
        WinHttpSendRequest(req.0, None, opt, olen, olen, 0).map_err(|e| e.to_string())?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| e.to_string())?;

        let mut status: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|e| e.to_string())?;

        let mut body = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > 1 << 20 {
                break;
            }
        }
        Ok(Response { status, body })
    }
}
