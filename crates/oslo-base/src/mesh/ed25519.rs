//! Pure-Rust RFC 8032 Ed25519 signing and verification using `sha2::Sha512`.

use sha2::{Digest, Sha512};

type Gf = [i64; 16];

const GF0: Gf = [0; 16];
const GF1: Gf = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const D: Gf = [
    0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070, 0xe898, 0x7779, 0x4079, 0x8cc7,
    0xfe73, 0x2b6f, 0x6cee, 0x5203,
];
const D2: Gf = [
    0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0, 0xd130, 0xeef3, 0x80f2, 0x198e,
    0xfce7, 0x56df, 0xd9dc, 0x2406,
];
const X: Gf = [
    0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c, 0xdc5c, 0xfdd6, 0xe231, 0xc0a4,
    0x53fe, 0xcd6e, 0x36d3, 0x2169,
];
const Y: Gf = [
    0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
    0x6666, 0x6666, 0x6666, 0x6666,
];
const I: Gf = [
    0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43, 0xd7a7, 0x3dfb, 0x0099, 0x2b4d,
    0xdf0b, 0x4fc1, 0x2480, 0x2b83,
];
const L: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

fn car25519(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += (c - 1) * 38;
        }
        o[i] -= c << 16;
    }
}

fn sel25519(p: &mut Gf, q: &mut Gf, b: i64) {
    let c = !(b - 1);
    for i in 0..16 {
        let t = c & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn pack25519(n: &Gf) -> [u8; 32] {
    let mut t = *n;
    car25519(&mut t);
    car25519(&mut t);
    car25519(&mut t);
    let mut m = GF0;
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        sel25519(&mut t, &mut m, 1 - b);
    }
    let mut o = [0u8; 32];
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
    o
}

fn unpack25519(n: &[u8; 32]) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = (n[2 * i] as i64) + ((n[2 * i + 1] as i64) << 8);
    }
    o[15] &= 0x7fff;
    o
}

fn a(x: &Gf, y: &Gf) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = x[i] + y[i];
    }
    o
}

fn z(x: &Gf, y: &Gf) -> Gf {
    let mut o = GF0;
    for i in 0..16 {
        o[i] = x[i] - y[i];
    }
    o
}

fn m(x: &Gf, y: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += x[i] * y[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o = GF0;
    o.copy_from_slice(&t[..16]);
    car25519(&mut o);
    car25519(&mut o);
    o
}

fn s(x: &Gf) -> Gf {
    m(x, x)
}

fn inv25519(i: &Gf) -> Gf {
    let mut c = *i;
    for b in (0..=253).rev() {
        c = s(&c);
        if b != 2 && b != 4 {
            c = m(&c, i);
        }
    }
    c
}

fn pow2523(i: &Gf) -> Gf {
    let mut c = *i;
    for b in (0..=250).rev() {
        c = s(&c);
        if b != 1 {
            c = m(&c, i);
        }
    }
    c
}

fn neq25519(x: &Gf, y: &Gf) -> bool {
    pack25519(x) != pack25519(y)
}

fn par25519(x: &Gf) -> u8 {
    pack25519(x)[0] & 1
}

type Point = [Gf; 4];

fn add(p: &mut Point, q: &Point) {
    let a0 = z(&p[1], &p[0]);
    let t0 = z(&q[1], &q[0]);
    let a1 = m(&a0, &t0);
    let b0 = a(&p[0], &p[1]);
    let t1 = a(&q[0], &q[1]);
    let b1 = m(&b0, &t1);
    let c0 = m(&p[3], &q[3]);
    let c1 = m(&c0, &D2);
    let d0 = m(&p[2], &q[2]);
    let d1 = a(&d0, &d0);
    let e = z(&b1, &a1);
    let f = z(&d1, &c1);
    let g = a(&d1, &c1);
    let h = a(&b1, &a1);
    p[0] = m(&e, &f);
    p[1] = m(&h, &g);
    p[2] = m(&g, &f);
    p[3] = m(&e, &h);
}

fn cswap(p: &mut Point, q: &mut Point, b: i64) {
    for i in 0..4 {
        sel25519(&mut p[i], &mut q[i], b);
    }
}

fn pack_point(p: &Point) -> [u8; 32] {
    let zi = inv25519(&p[2]);
    let tx = m(&p[0], &zi);
    let ty = m(&p[1], &zi);
    let mut r = pack25519(&ty);
    r[31] ^= par25519(&tx) << 7;
    r
}

fn scalarmult(q_in: &Point, s: &[u8; 32]) -> Point {
    let mut p = [GF0, GF1, GF1, GF0];
    let mut q = *q_in;
    for i in (0..256).rev() {
        let b = ((s[i >> 3] >> (i & 7)) & 1) as i64;
        cswap(&mut p, &mut q, b);
        add(&mut q, &p);
        let p_copy = p;
        add(&mut p, &p_copy);
        cswap(&mut p, &mut q, b);
    }
    p
}

fn scalarbase(s: &[u8; 32]) -> Point {
    let q = [X, Y, GF1, m(&X, &Y)];
    scalarmult(&q, s)
}

fn unpackneg(p: &[u8; 32]) -> Option<Point> {
    let y = unpack25519(p);
    let mut num = s(&y);
    let mut den = m(&num, &D);
    num = z(&num, &GF1);
    den = a(&den, &GF1);
    let mut x = m(&num, &inv25519(&den));
    let mut chk = m(&s(&x), &den);
    if neq25519(&chk, &num) {
        let x2 = m(&num, &pow2523(&m(&num, &s(&den))));
        // Standard RFC 8032 / TweetNaCl sqrt(u/v):
        let _ = x2;
    }
    // Use TweetNaCl's exact sqrt(num/den) formula:
    let den2 = s(&den);
    let den4 = s(&den2);
    let den6 = m(&den2, &den4);
    let mut t = m(&den6, &num);
    t = m(&t, &den);
    t = pow2523(&t);
    t = m(&t, &num);
    t = m(&t, &den);
    t = m(&t, &den);
    x = m(&t, &den);
    chk = m(&s(&x), &den);
    if neq25519(&chk, &num) {
        x = m(&x, &I);
    }
    chk = m(&s(&x), &den);
    if neq25519(&chk, &num) {
        return None;
    }
    if par25519(&x) == (p[31] >> 7) {
        x = z(&GF0, &x);
    }
    let pt = m(&x, &y);
    Some([x, y, GF1, pt])
}

fn mod_l(x: &mut [i64; 64]) -> [u8; 32] {
    for i in (32..64).rev() {
        let mut carry = 0i64;
        for j in (i - 32)..(i - 12) {
            x[j] += carry - 16 * x[i] * (L[j - (i - 32)] as i64);
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
        }
        x[i - 12] += carry;
        x[i] = 0;
    }
    let mut carry = 0i64;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * (L[j] as i64);
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 {
        x[j] -= carry * (L[j] as i64);
    }
    let mut r = [0u8; 32];
    for i in 0..32 {
        if i < 31 {
            x[i + 1] += x[i] >> 8;
        }
        r[i] = (x[i] & 255) as u8;
    }
    r
}

fn reduce(h: &[u8; 64]) -> [u8; 32] {
    let mut x = [0i64; 64];
    for i in 0..64 {
        x[i] = h[i] as i64;
    }
    mod_l(&mut x)
}

fn scalar_lt_l(s: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        if s[i] < L[i] {
            return true;
        }
        if s[i] > L[i] {
            return false;
        }
    }
    false
}

fn clamp_scalar(h: &mut [u8; 32]) {
    h[0] &= 248;
    h[31] &= 127;
    h[31] |= 64;
}

/// Fill `buf` with OS cryptographic random bytes.
pub fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buf).map_err(|e| format!("random bytes: {e}"))
}

/// Derive a 32-byte Ed25519 public key from a 32-byte private seed.
pub fn public_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    let d: [u8; 64] = Sha512::digest(seed).into();
    let mut a_scalar = [0u8; 32];
    a_scalar.copy_from_slice(&d[..32]);
    clamp_scalar(&mut a_scalar);
    pack_point(&scalarbase(&a_scalar))
}

/// Sign `msg` with a 32-byte Ed25519 seed, returning the 64-byte RFC 8032 signature.
pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let d: [u8; 64] = Sha512::digest(seed).into();
    let mut a_scalar = [0u8; 32];
    a_scalar.copy_from_slice(&d[..32]);
    clamp_scalar(&mut a_scalar);
    let pk = pack_point(&scalarbase(&a_scalar));

    let mut rh = Sha512::new();
    rh.update(&d[32..64]);
    rh.update(msg);
    let r_hash: [u8; 64] = rh.finalize().into();
    let r = reduce(&r_hash);
    let r_enc = pack_point(&scalarbase(&r));

    let mut kh = Sha512::new();
    kh.update(r_enc);
    kh.update(pk);
    kh.update(msg);
    let k_hash: [u8; 64] = kh.finalize().into();
    let k = reduce(&k_hash);

    let mut x = [0i64; 64];
    for i in 0..32 {
        x[i] = r[i] as i64;
    }
    for i in 0..32 {
        for j in 0..32 {
            x[i + j] += (k[i] as i64) * (a_scalar[j] as i64);
        }
    }
    let s_enc = mod_l(&mut x);

    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r_enc);
    sig[32..].copy_from_slice(&s_enc);
    sig
}

/// Verify an RFC 8032 Ed25519 signature over `msg`.
pub fn verify(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let mut r_bytes = [0u8; 32];
    let mut s_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&sig[..32]);
    s_bytes.copy_from_slice(&sig[32..]);
    if !scalar_lt_l(&s_bytes) {
        return false;
    }
    let Some(neg_a) = unpackneg(pk) else {
        return false;
    };
    let mut kh = Sha512::new();
    kh.update(r_bytes);
    kh.update(pk);
    kh.update(msg);
    let k_hash: [u8; 64] = kh.finalize().into();
    let k = reduce(&k_hash);

    let mut r_check = scalarmult(&neg_a, &k);
    let sb = scalarbase(&s_bytes);
    add(&mut r_check, &sb);
    pack_point(&r_check) == r_bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn rfc8032_section_7_1_vectors() {
        let cases = [
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            (
                "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
                "72",
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
            ),
            (
                "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "af82",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ];

        for (seed_hex, pk_hex, msg_hex, sig_hex) in cases {
            let seed: [u8; 32] = unhex(seed_hex).try_into().unwrap();
            let want_pk: [u8; 32] = unhex(pk_hex).try_into().unwrap();
            let msg = unhex(msg_hex);
            let want_sig: [u8; 64] = unhex(sig_hex).try_into().unwrap();

            let pk = public_from_seed(&seed);
            assert_eq!(pk, want_pk);
            let sig = sign(&seed, &msg);
            assert_eq!(sig, want_sig);
            assert!(verify(&pk, &msg, &sig));

            let mut bad = sig;
            bad[0] ^= 1;
            assert!(!verify(&pk, &msg, &bad));
        }
    }
}
