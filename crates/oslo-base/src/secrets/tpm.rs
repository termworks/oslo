//! Pure-Rust TPM 2.0 key sealing over `/dev/tpmrm0` (or `$OSLO_TPM_DEVICE`).

use base64::Engine;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use zeroize::Zeroizing;

/// Text prefix for a TPM2-sealed secret key file.
pub const PREFIX: &str = "OSLO-TPM-1:";

/// Environment override for the TPM device path (supports `unix:<sock>` for `swtpm`).
pub const ENV_DEVICE: &str = "OSLO_TPM_DEVICE";

const DEFAULT_DEVICE: &str = "/dev/tpmrm0";

const ST_NO_SESSIONS: u16 = 0x8001;
const ST_SESSIONS: u16 = 0x8002;
const CC_CREATE_PRIMARY: u32 = 0x0000_0131;
const CC_CREATE: u32 = 0x0000_0153;
const CC_LOAD: u32 = 0x0000_0157;
const CC_UNSEAL: u32 = 0x0000_015E;
const CC_FLUSH_CONTEXT: u32 = 0x0000_0165;

const RH_OWNER: u32 = 0x4000_0001;
const RS_PW: u32 = 0x4000_0009;

const ALG_AES: u16 = 0x0006;
const ALG_KEYEDHASH: u16 = 0x0008;
const ALG_SHA256: u16 = 0x000B;
const ALG_NULL: u16 = 0x0010;
const ALG_ECC: u16 = 0x0023;
const ALG_CFB: u16 = 0x0043;
const ECC_NIST_P256: u16 = 0x0003;

/// fixedTPM | fixedParent | sensitiveDataOrigin | userWithAuth | noDA | restricted | decrypt
const ATTR_SRK: u32 = 0x0003_0472;
/// fixedTPM | fixedParent | userWithAuth | noDA
const ATTR_SEALED: u32 = 0x0000_0452;

/// Status of the local TPM2 device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    Ready(String),
    Missing(String),
    Denied(String),
    Error(String, String),
}

/// Probe whether the configured TPM2 device is present and accessible.
pub fn status() -> DeviceState {
    let target = device_target();
    if let Some(sock) = target.strip_prefix("unix:") {
        return match UnixStream::connect(sock) {
            Ok(_) => DeviceState::Ready(target),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => DeviceState::Missing(target),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                DeviceState::Denied(target)
            }
            Err(e) => DeviceState::Error(target, e.to_string()),
        };
    }
    match OpenOptions::new().read(true).write(true).open(&target) {
        Ok(_) => DeviceState::Ready(target),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DeviceState::Missing(target),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => DeviceState::Denied(target),
        Err(e) => DeviceState::Error(target, e.to_string()),
    }
}

/// Check whether a key file's first non-comment line is TPM-sealed.
pub fn is_sealed_text(text: &str) -> bool {
    first_line(text).is_some_and(|line| line.starts_with(PREFIX))
}

/// Check whether the file at `path` holds an `OSLO-TPM-1:` key.
pub fn is_sealed_file(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .map(|text| is_sealed_text(&text))
        .unwrap_or(false)
}

/// Seal a 32-byte secret key into an `OSLO-TPM-1:<base64>\n` text blob.
pub fn seal_key(secret: &[u8; super::native::KEY]) -> Result<String, String> {
    let mut dev = TpmDevice::open()?;
    let primary = dev.create_primary()?;
    let created = dev.create_sealed(primary, secret);
    let _ = dev.flush_context(primary);
    let (out_pub, out_priv) = created?;

    let mut blob = Vec::with_capacity(4 + out_pub.len() + out_priv.len());
    put_u16_slice(&mut blob, &out_pub)?;
    put_u16_slice(&mut blob, &out_priv)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&blob);
    Ok(format!("{PREFIX}{encoded}\n"))
}

/// Clear all cached unsealed TPM2 keys in this process.
pub fn clear_cache() {
    if let Some(cache) = UNSEAL_CACHE.get()
        && let Ok(mut map) = cache.lock()
    {
        map.clear();
    }
}

/// Unseal an `OSLO-TPM-1:` text blob back into a 32-byte secret key.
pub fn unseal_key(text: &str) -> Result<super::native::SecretKey, String> {
    let line = first_line(text).ok_or_else(|| "there is no key in it".to_string())?;
    let body = line
        .strip_prefix(PREFIX)
        .ok_or_else(|| format!("a TPM key begins with {PREFIX}"))?;
    let target = device_target();
    let digest = cache_key(&target, line);
    if let Ok(map) = unseal_cache().lock()
        && let Some(cached) = map.get(&digest)
    {
        return Ok(Zeroizing::new(**cached));
    }

    let blob = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|_| "TPM key is not valid base64".to_string())?;

    let mut cur = blob.as_slice();
    let in_pub = take_u16_slice(&mut cur)?;
    let in_priv = take_u16_slice(&mut cur)?;
    if !cur.is_empty() {
        return Err("TPM key has trailing bytes".into());
    }

    let mut dev = TpmDevice::open()?;
    let primary = dev.create_primary()?;
    let result = (|| {
        let obj = dev.load(primary, in_priv, in_pub)?;
        let data = dev.unseal(obj);
        let _ = dev.flush_context(obj);
        data
    })();
    let _ = dev.flush_context(primary);

    let plain = result?;
    if plain.len() != super::native::KEY {
        return Err(format!(
            "TPM unsealed {} bytes, expected {}",
            plain.len(),
            super::native::KEY
        ));
    }
    let mut key = Zeroizing::new([0u8; super::native::KEY]);
    key.copy_from_slice(&plain);
    if let Ok(mut map) = unseal_cache().lock() {
        map.insert(digest, Zeroizing::new(*key));
    }
    Ok(key)
}

type UnsealCache = HashMap<[u8; 32], super::native::SecretKey>;

static UNSEAL_CACHE: OnceLock<Mutex<UnsealCache>> = OnceLock::new();

fn unseal_cache() -> &'static Mutex<UnsealCache> {
    UNSEAL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(target: &str, line: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"oslo-tpm-cache-v1\0");
    hasher.update(target.as_bytes());
    hasher.update(b"\0");
    hasher.update(line.trim().as_bytes());
    hasher.finalize().into()
}

fn device_target() -> String {
    std::env::var(ENV_DEVICE)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_DEVICE.to_string())
}

fn first_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
}

enum TpmDevice {
    File(std::fs::File),
    Unix(UnixStream),
}

impl TpmDevice {
    fn open() -> Result<Self, String> {
        let target = device_target();
        if let Some(sock) = target.strip_prefix("unix:") {
            let stream =
                UnixStream::connect(sock).map_err(|e| format!("TPM socket {sock}: {e}"))?;
            return Ok(Self::Unix(stream));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    format!("TPM device {target} not found on this machine")
                }
                std::io::ErrorKind::PermissionDenied => {
                    format!("permission denied opening {target} (add your user to the `tss` group)")
                }
                _ => format!("open {target}: {e}"),
            })?;
        Ok(Self::File(file))
    }

    fn transmit(&mut self, cmd: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        match self {
            Self::File(f) => {
                f.write_all(cmd).map_err(|e| format!("TPM write: {e}"))?;
                let mut buf = Zeroizing::new(vec![0u8; 4096]);
                let n = f.read(&mut buf).map_err(|e| format!("TPM read: {e}"))?;
                buf.truncate(n);
                check_response(&buf)?;
                Ok(buf)
            }
            Self::Unix(s) => {
                s.write_all(cmd).map_err(|e| format!("TPM write: {e}"))?;
                let mut head = [0u8; 10];
                s.read_exact(&mut head)
                    .map_err(|e| format!("TPM read header: {e}"))?;
                let size = u32::from_be_bytes([head[2], head[3], head[4], head[5]]) as usize;
                if !(10..=4096).contains(&size) {
                    return Err(format!("invalid TPM response size {size}"));
                }
                let mut buf = Zeroizing::new(vec![0u8; size]);
                buf[..10].copy_from_slice(&head);
                s.read_exact(&mut buf[10..])
                    .map_err(|e| format!("TPM read body: {e}"))?;
                check_response(&buf)?;
                Ok(buf)
            }
        }
    }

    fn create_primary(&mut self) -> Result<u32, String> {
        let mut cmd = CmdBuf::new(ST_SESSIONS, CC_CREATE_PRIMARY);
        cmd.u32(RH_OWNER);
        cmd.empty_pw_auth();
        // inSensitive: empty userAuth + empty data
        cmd.tpm2b(&[0, 0, 0, 0]);
        // inPublic: deterministic ECC P-256 Storage Root Key
        let mut pub_area = Vec::with_capacity(48);
        pub_area.extend_from_slice(&ALG_ECC.to_be_bytes());
        pub_area.extend_from_slice(&ALG_SHA256.to_be_bytes());
        pub_area.extend_from_slice(&ATTR_SRK.to_be_bytes());
        pub_area.extend_from_slice(&0u16.to_be_bytes()); // empty authPolicy
        pub_area.extend_from_slice(&ALG_AES.to_be_bytes());
        pub_area.extend_from_slice(&128u16.to_be_bytes());
        pub_area.extend_from_slice(&ALG_CFB.to_be_bytes());
        pub_area.extend_from_slice(&ALG_NULL.to_be_bytes()); // scheme
        pub_area.extend_from_slice(&ECC_NIST_P256.to_be_bytes());
        pub_area.extend_from_slice(&ALG_NULL.to_be_bytes()); // kdf
        pub_area.extend_from_slice(&0u16.to_be_bytes()); // unique.x
        pub_area.extend_from_slice(&0u16.to_be_bytes()); // unique.y
        cmd.tpm2b(&pub_area);
        cmd.tpm2b(&[]); // outsideInfo
        cmd.u32(0); // creationPCR count = 0

        let resp = self.transmit(&cmd.finish())?;
        if resp.len() < 14 {
            return Err("truncated CreatePrimary response".into());
        }
        Ok(u32::from_be_bytes([resp[10], resp[11], resp[12], resp[13]]))
    }

    fn create_sealed(&mut self, parent: u32, secret: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        let mut cmd = CmdBuf::new(ST_SESSIONS, CC_CREATE);
        cmd.u32(parent);
        cmd.empty_pw_auth();

        let mut sensitive = Zeroizing::new(Vec::with_capacity(4 + secret.len()));
        sensitive.extend_from_slice(&0u16.to_be_bytes()); // empty userAuth
        sensitive.extend_from_slice(&(secret.len() as u16).to_be_bytes());
        sensitive.extend_from_slice(secret);
        cmd.tpm2b(&sensitive);

        let mut pub_area = Vec::with_capacity(16);
        pub_area.extend_from_slice(&ALG_KEYEDHASH.to_be_bytes());
        pub_area.extend_from_slice(&ALG_SHA256.to_be_bytes());
        pub_area.extend_from_slice(&ATTR_SEALED.to_be_bytes());
        pub_area.extend_from_slice(&0u16.to_be_bytes()); // empty authPolicy
        pub_area.extend_from_slice(&ALG_NULL.to_be_bytes()); // keyedHash scheme
        pub_area.extend_from_slice(&0u16.to_be_bytes()); // empty unique
        cmd.tpm2b(&pub_area);
        cmd.tpm2b(&[]); // outsideInfo
        cmd.u32(0); // creationPCR count = 0

        let resp = self.transmit(&cmd.finish())?;
        if resp.len() < 14 {
            return Err("truncated Create response".into());
        }
        let mut cur = &resp[14..];
        let out_priv = take_u16_slice(&mut cur)?.to_vec();
        let out_pub = take_u16_slice(&mut cur)?.to_vec();
        Ok((out_pub, out_priv))
    }

    fn load(&mut self, parent: u32, in_priv: &[u8], in_pub: &[u8]) -> Result<u32, String> {
        let mut cmd = CmdBuf::new(ST_SESSIONS, CC_LOAD);
        cmd.u32(parent);
        cmd.empty_pw_auth();
        cmd.tpm2b(in_priv);
        cmd.tpm2b(in_pub);

        let resp = self.transmit(&cmd.finish())?;
        if resp.len() < 14 {
            return Err("truncated Load response".into());
        }
        Ok(u32::from_be_bytes([resp[10], resp[11], resp[12], resp[13]]))
    }

    fn unseal(&mut self, handle: u32) -> Result<Zeroizing<Vec<u8>>, String> {
        let mut cmd = CmdBuf::new(ST_SESSIONS, CC_UNSEAL);
        cmd.u32(handle);
        cmd.empty_pw_auth();

        let resp = self.transmit(&cmd.finish())?;
        if resp.len() < 14 {
            return Err("truncated Unseal response".into());
        }
        let mut cur = &resp[14..];
        let data = take_u16_slice(&mut cur)?;
        Ok(Zeroizing::new(data.to_vec()))
    }

    fn flush_context(&mut self, handle: u32) -> Result<(), String> {
        let mut cmd = CmdBuf::new(ST_NO_SESSIONS, CC_FLUSH_CONTEXT);
        cmd.u32(handle);
        let _ = self.transmit(&cmd.finish())?;
        Ok(())
    }
}

fn check_response(resp: &[u8]) -> Result<(), String> {
    if resp.len() < 10 {
        return Err("truncated TPM response".into());
    }
    let rc = u32::from_be_bytes([resp[6], resp[7], resp[8], resp[9]]);
    if rc != 0 {
        return Err(format!("TPM2 error 0x{rc:08x}"));
    }
    Ok(())
}

struct CmdBuf {
    buf: Zeroizing<Vec<u8>>,
}

impl CmdBuf {
    fn new(tag: u16, code: u32) -> Self {
        let mut buf = Zeroizing::new(Vec::with_capacity(128));
        buf.extend_from_slice(&tag.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&code.to_be_bytes());
        Self { buf }
    }

    fn u32(&mut self, val: u32) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    fn empty_pw_auth(&mut self) {
        self.u32(9);
        self.u32(RS_PW);
        self.buf.extend_from_slice(&0u16.to_be_bytes());
        self.buf.push(0);
        self.buf.extend_from_slice(&0u16.to_be_bytes());
    }

    fn tpm2b(&mut self, data: &[u8]) {
        self.buf
            .extend_from_slice(&(data.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(data);
    }

    fn finish(mut self) -> Zeroizing<Vec<u8>> {
        let len = (self.buf.len() as u32).to_be_bytes();
        self.buf[2..6].copy_from_slice(&len);
        self.buf
    }
}

fn put_u16_slice(out: &mut Vec<u8>, data: &[u8]) -> Result<(), String> {
    let len = u16::try_from(data.len()).map_err(|_| "TPM blob too large".to_string())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(data);
    Ok(())
}

fn take_u16_slice<'a>(cur: &mut &'a [u8]) -> Result<&'a [u8], String> {
    if cur.len() < 2 {
        return Err("truncated TPM blob length".into());
    }
    let len = u16::from_be_bytes([cur[0], cur[1]]) as usize;
    *cur = &cur[2..];
    if cur.len() < len {
        return Err("truncated TPM blob body".into());
    }
    let (head, rest) = cur.split_at(len);
    *cur = rest;
    Ok(head)
}

#[cfg(test)]
#[path = "tpm_tests.rs"]
mod tests;
