use super::*;
use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Serializes tests that mutate `$OSLO_TPM_DEVICE` or `$XDG_STATE_HOME`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct MockTpm {
    socket: std::path::PathBuf,
    stop: Arc<AtomicBool>,
    create_primary_calls: Arc<AtomicUsize>,
    fail_rc: Arc<AtomicU32>,
    thread: Option<std::thread::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl MockTpm {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("swtpm.sock");
        let listener = UnixListener::bind(&socket).expect("bind mock tpm");
        let stop = Arc::new(AtomicBool::new(false));
        let create_primary_calls = Arc::new(AtomicUsize::new(0));
        let fail_rc = Arc::new(AtomicU32::new(0));

        let stop_flag = Arc::clone(&stop);
        let calls = Arc::clone(&create_primary_calls);
        let rc_flag = Arc::clone(&fail_rc);
        let thread = std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else { continue };
                serve_tpm(stream, &calls, &rc_flag);
            }
        });

        Self {
            socket,
            stop,
            create_primary_calls,
            fail_rc,
            thread: Some(thread),
            _dir: dir,
        }
    }

    fn device_env(&self) -> String {
        format!("unix:{}", self.socket.display())
    }
}

impl Drop for MockTpm {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn serve_tpm(mut stream: UnixStream, create_primary_calls: &AtomicUsize, fail_rc: &AtomicU32) {
    let mut loaded: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut next_handle: u32 = 0x8000_0001;
    loop {
        let mut head = [0u8; 10];
        if stream.read_exact(&mut head).is_err() {
            break;
        }
        let size = u32::from_be_bytes([head[2], head[3], head[4], head[5]]) as usize;
        if !(10..=4096).contains(&size) {
            break;
        }
        let mut cmd = vec![0u8; size];
        cmd[..10].copy_from_slice(&head);
        if stream.read_exact(&mut cmd[10..]).is_err() {
            break;
        }
        let code = u32::from_be_bytes([cmd[6], cmd[7], cmd[8], cmd[9]]);
        let rc = fail_rc.load(Ordering::SeqCst);
        let resp = if rc != 0 {
            tpm_error(rc)
        } else {
            handle_tpm_cmd(
                code,
                &cmd[10..],
                &mut loaded,
                &mut next_handle,
                create_primary_calls,
            )
        };
        if stream.write_all(&resp).is_err() {
            break;
        }
    }
}

fn handle_tpm_cmd(
    code: u32,
    body: &[u8],
    loaded: &mut HashMap<u32, Vec<u8>>,
    next_handle: &mut u32,
    create_primary_calls: &AtomicUsize,
) -> Vec<u8> {
    match code {
        CC_CREATE_PRIMARY => {
            create_primary_calls.fetch_add(1, Ordering::SeqCst);
            let handle = *next_handle;
            *next_handle += 1;
            let mut resp = tpm_ok(ST_SESSIONS);
            resp.extend_from_slice(&handle.to_be_bytes());
            finish_resp(resp)
        }
        CC_CREATE => {
            let mut cur = &body[4..];
            let auth_len = u32::from_be_bytes([cur[0], cur[1], cur[2], cur[3]]) as usize;
            cur = &cur[4 + auth_len..];
            let sensitive = take_u16_slice(&mut cur).expect("inSensitive");
            let mut scur = sensitive;
            let _user_auth = take_u16_slice(&mut scur).expect("userAuth");
            let secret = take_u16_slice(&mut scur).expect("data");

            let out_priv: Vec<u8> = secret.iter().map(|b| b ^ 0xA5).collect();
            let out_pub = b"mock-pub".to_vec();
            let mut resp = tpm_ok(ST_SESSIONS);
            resp.extend_from_slice(&0u32.to_be_bytes());
            put_u16_slice(&mut resp, &out_priv).expect("outPriv");
            put_u16_slice(&mut resp, &out_pub).expect("outPub");
            finish_resp(resp)
        }
        CC_LOAD => {
            let mut cur = &body[4..];
            let auth_len = u32::from_be_bytes([cur[0], cur[1], cur[2], cur[3]]) as usize;
            cur = &cur[4 + auth_len..];
            let in_priv = take_u16_slice(&mut cur).expect("inPriv");
            let _in_pub = take_u16_slice(&mut cur).expect("inPub");
            let secret: Vec<u8> = in_priv.iter().map(|b| b ^ 0xA5).collect();
            let handle = *next_handle;
            *next_handle += 1;
            loaded.insert(handle, secret);
            let mut resp = tpm_ok(ST_SESSIONS);
            resp.extend_from_slice(&handle.to_be_bytes());
            finish_resp(resp)
        }
        CC_UNSEAL => {
            let handle = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
            let Some(secret) = loaded.get(&handle) else {
                return tpm_error(0x0000_018B);
            };
            let mut resp = tpm_ok(ST_SESSIONS);
            resp.extend_from_slice(&0u32.to_be_bytes());
            put_u16_slice(&mut resp, secret).expect("unseal data");
            finish_resp(resp)
        }
        CC_FLUSH_CONTEXT => {
            let handle = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
            loaded.remove(&handle);
            finish_resp(tpm_ok(ST_NO_SESSIONS))
        }
        _ => tpm_error(0x0000_0143),
    }
}

fn tpm_ok(tag: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

fn tpm_error(rc: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.extend_from_slice(&ST_NO_SESSIONS.to_be_bytes());
    out.extend_from_slice(&10u32.to_be_bytes());
    out.extend_from_slice(&rc.to_be_bytes());
    out
}

fn finish_resp(mut out: Vec<u8>) -> Vec<u8> {
    let len = (out.len() as u32).to_be_bytes();
    out[2..6].copy_from_slice(&len);
    out
}

struct EnvGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var_os(key);
        unsafe { std::env::set_var(key, val) };
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

#[test]
fn seal_unseal_roundtrip_and_process_cache() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_cache();
    let mock = MockTpm::start();
    let _env = EnvGuard::set(ENV_DEVICE, &mock.device_env());

    assert_eq!(status(), DeviceState::Ready(mock.device_env()));

    let secret = [0x42u8; super::super::native::KEY];
    let sealed = seal_key(&secret).expect("seal");
    assert!(is_sealed_text(&sealed));
    assert_eq!(mock.create_primary_calls.load(Ordering::SeqCst), 1);

    let first = unseal_key(&sealed).expect("first unseal");
    assert_eq!(*first, secret);
    assert_eq!(mock.create_primary_calls.load(Ordering::SeqCst), 2);

    let second = unseal_key(&sealed).expect("cached unseal");
    assert_eq!(*second, secret);
    assert_eq!(mock.create_primary_calls.load(Ordering::SeqCst), 2);

    clear_cache();
    let third = unseal_key(&sealed).expect("post-clear unseal");
    assert_eq!(*third, secret);
    assert_eq!(mock.create_primary_calls.load(Ordering::SeqCst), 3);
}

#[test]
fn tpm_error_code_and_malformed_blobs_fail_cleanly() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_cache();
    let mock = MockTpm::start();
    let _env = EnvGuard::set(ENV_DEVICE, &mock.device_env());

    assert!(unseal_key("").is_err());
    assert!(unseal_key("OSLO-KEY-1:abc").is_err());
    assert!(unseal_key("OSLO-TPM-1:!!!not-base64!!!").is_err());
    let mut bad = Vec::new();
    put_u16_slice(&mut bad, b"pub").unwrap();
    put_u16_slice(&mut bad, b"priv").unwrap();
    bad.push(0xFF);
    let trailing = format!(
        "{PREFIX}{}\n",
        base64::engine::general_purpose::STANDARD.encode(&bad)
    );
    assert!(unseal_key(&trailing).unwrap_err().contains("trailing"));

    mock.fail_rc.store(0x0000_0101, Ordering::SeqCst);
    let err = seal_key(&[1u8; 32]).unwrap_err();
    assert!(err.contains("0x00000101"), "{err}");
}

#[test]
fn missing_device_reports_missing_status() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::set(ENV_DEVICE, "unix:/nonexistent-oslo-tpm-test.sock");
    assert_eq!(
        status(),
        DeviceState::Missing("unix:/nonexistent-oslo-tpm-test.sock".to_string())
    );
}

#[test]
fn key_file_and_profile_key_tpm_lifecycle() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_cache();
    let mock = MockTpm::start();
    let _tpm = EnvGuard::set(ENV_DEVICE, &mock.device_env());
    let dir = tempfile::tempdir().expect("tempdir");
    let _state = EnvGuard::set("XDG_STATE_HOME", dir.path().to_str().unwrap());

    let file_key = dir.path().join("store.key");
    let created = super::super::key::generate_tpm(&file_key).expect("generate_tpm");
    assert!(is_sealed_file(&file_key));
    let opened = super::super::native::read_secret(&std::fs::read_to_string(&file_key).unwrap())
        .expect("read_secret");
    assert_eq!(*opened, *created);

    let plain_key = dir.path().join("plain.key");
    let orig = super::super::key::generate(&plain_key).expect("generate");
    assert!(!is_sealed_file(&plain_key));
    let sealed_orig = super::super::key::seal_file_tpm(&plain_key).expect("seal_file_tpm");
    assert_eq!(*sealed_orig, *orig);
    assert!(is_sealed_file(&plain_key));
    assert!(super::super::key::seal_file_tpm(&plain_key).is_err());

    let pkey = crate::track::profile::key::generate("tpmtest").expect("profile generate");
    assert!(!crate::track::profile::key::is_sealed("tpmtest"));
    let sealed_p = crate::track::profile::key::seal_tpm("tpmtest").expect("profile seal_tpm");
    assert_eq!(*sealed_p, *pkey);
    assert!(crate::track::profile::key::is_sealed("tpmtest"));
    assert!(crate::track::profile::key::seal_tpm("tpmtest").is_err());
    let read_back = crate::track::profile::key::read("tpmtest")
        .expect("profile read")
        .expect("present");
    assert_eq!(*read_back, *pkey);

    let pkey2 = crate::track::profile::key::generate_tpm("tpmfresh").expect("profile generate_tpm");
    assert!(crate::track::profile::key::is_sealed("tpmfresh"));
    let read2 = crate::track::profile::key::read("tpmfresh")
        .expect("read fresh")
        .expect("present");
    assert_eq!(*read2, *pkey2);

    crate::track::profile::key::install_tpm("tpmimp", &pkey).expect("profile install_tpm");
    assert!(crate::track::profile::key::is_sealed("tpmimp"));
    assert_eq!(
        *crate::track::profile::key::read("tpmimp").unwrap().unwrap(),
        *pkey
    );
}
