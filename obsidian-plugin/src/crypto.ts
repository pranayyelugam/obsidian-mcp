import { sha256Hex } from "./mirror";

// ---------------------------------------------------------------------------
// Hex Helpers
// ---------------------------------------------------------------------------

const HEX_RE = /^[0-9a-fA-F]*$/;

/** Encode bytes as lowercase hexadecimal. */
export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

/** Decode a strict even-length hexadecimal string into bytes. */
export function hexToBytes(hex: string): Uint8Array {
  if (typeof hex !== "string" || hex.length % 2 !== 0 || !HEX_RE.test(hex)) {
    throw new Error("Invalid hexadecimal string");
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

// ---------------------------------------------------------------------------
// Pure-TypeScript FIPS 180-4 SHA-512
// ---------------------------------------------------------------------------

const MASK64 = 0xffffffffffffffffn;

const SHA512_IV: readonly bigint[] = [
  0x6a09e667f3bcc908n,
  0xbb67ae8584caa73bn,
  0x3c6ef372fe94f82bn,
  0xa54ff53a5f1d36f1n,
  0x510e527fade682d1n,
  0x9b05688c2b3e6c1fn,
  0x1f83d9abfb41bd6bn,
  0x5be0cd19137e2179n,
];

const SHA512_K: readonly bigint[] = [
  0x428a2f98d728ae22n, 0x7137449123ef65cdn, 0xb5c0fbcfec4d3b2fn, 0xe9b5dba58189dbbcn,
  0x3956c25bf348b538n, 0x59f111f1b605d019n, 0x923f82a4af194f9bn, 0xab1c5ed5da6d8118n,
  0xd807aa98a3030242n, 0x12835b0145706fben, 0x243185be4ee4b28cn, 0x550c7dc3d5ffb4e2n,
  0x72be5d74f27b896fn, 0x80deb1fe3b1696b1n, 0x9bdc06a725c71235n, 0xc19bf174cf692694n,
  0xe49b69c19ef14ad2n, 0xefbe4786384f25e3n, 0x0fc19dc68b8cd5b5n, 0x240ca1cc77ac9c65n,
  0x2de92c6f592b0275n, 0x4a7484aa6ea6e483n, 0x5cb0a9dcbd41fbd4n, 0x76f988da831153b5n,
  0x983e5152ee66dfabn, 0xa831c66d2db43210n, 0xb00327c898fb213fn, 0xbf597fc7beef0ee4n,
  0xc6e00bf33da88fc2n, 0xd5a79147930aa725n, 0x06ca6351e003826fn, 0x142929670a0e6e70n,
  0x27b70a8546d22ffcn, 0x2e1b21385c26c926n, 0x4d2c6dfc5ac42aedn, 0x53380d139d95b3dfn,
  0x650a73548baf63den, 0x766a0abb3c77b2a8n, 0x81c2c92e47edaee6n, 0x92722c851482353bn,
  0xa2bfe8a14cf10364n, 0xa81a664bbc423001n, 0xc24b8b70d0f89791n, 0xc76c51a30654be30n,
  0xd192e819d6ef5218n, 0xd69906245565a910n, 0xf40e35855771202an, 0x106aa07032bbd1b8n,
  0x19a4c116b8d2d0c8n, 0x1e376c085141ab53n, 0x2748774cdf8eeb99n, 0x34b0bcb5e19b48a8n,
  0x391c0cb3c5c95a63n, 0x4ed8aa4ae3418acbn, 0x5b9cca4f7763e373n, 0x682e6ff3d6b2b8a3n,
  0x748f82ee5defb2fcn, 0x78a5636f43172f60n, 0x84c87814a1f0ab72n, 0x8cc702081a6439ecn,
  0x90befffa23631e28n, 0xa4506cebde82bde9n, 0xbef9a3f7b2c67915n, 0xc67178f2e372532bn,
  0xca273eceea26619cn, 0xd186b8c721c0c207n, 0xeada7dd6cde0eb1en, 0xf57d4f7fee6ed178n,
  0x06f067aa72176fban, 0x0a637dc5a2c898a6n, 0x113f9804bef90daen, 0x1b710b35131c471bn,
  0x28db77f523047d84n, 0x32caab7b40c72493n, 0x3c9ebe0a15c9bebcn, 0x431d67c49c100d4cn,
  0x4cc5d4becb3e42b6n, 0x597f299cfc657e2an, 0x5fcb6fab3ad6faecn, 0x6c44198c4a475817n,
];

function rotr64(x: bigint, n: bigint): bigint {
  return ((x >> n) | (x << (64n - n))) & MASK64;
}

/** Pure-TypeScript FIPS 180-4 SHA-512 returning a 64-byte digest. */
export function sha512(bytes: Uint8Array): Uint8Array {
  const len = bytes.length;
  const totalLen = Math.ceil((len + 17) / 128) * 128;
  const padded = new Uint8Array(totalLen);
  padded.set(bytes);
  padded[len] = 0x80;

  const bitLen = BigInt(len) * 8n;
  const hiLen = (bitLen >> 64n) & MASK64;
  const loLen = bitLen & MASK64;
  const view = new DataView(padded.buffer);
  view.setBigUint64(totalLen - 16, hiLen, false);
  view.setBigUint64(totalLen - 8, loLen, false);

  let h0 = SHA512_IV[0];
  let h1 = SHA512_IV[1];
  let h2 = SHA512_IV[2];
  let h3 = SHA512_IV[3];
  let h4 = SHA512_IV[4];
  let h5 = SHA512_IV[5];
  let h6 = SHA512_IV[6];
  let h7 = SHA512_IV[7];

  const w = new Array<bigint>(80);

  for (let offset = 0; offset < totalLen; offset += 128) {
    for (let i = 0; i < 16; i++) {
      w[i] = view.getBigUint64(offset + i * 8, false);
    }
    for (let i = 16; i < 80; i++) {
      const w15 = w[i - 15];
      const w2 = w[i - 2];
      const s0 = rotr64(w15, 1n) ^ rotr64(w15, 8n) ^ (w15 >> 7n);
      const s1 = rotr64(w2, 19n) ^ rotr64(w2, 61n) ^ (w2 >> 6n);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & MASK64;
    }

    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;

    for (let i = 0; i < 80; i++) {
      const S1 = rotr64(e, 14n) ^ rotr64(e, 18n) ^ rotr64(e, 41n);
      const ch = (e & f) ^ ((e ^ MASK64) & g);
      const temp1 = (h + S1 + ch + SHA512_K[i] + w[i]) & MASK64;
      const S0 = rotr64(a, 28n) ^ rotr64(a, 34n) ^ rotr64(a, 39n);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) & MASK64;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) & MASK64;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) & MASK64;
    }

    h0 = (h0 + a) & MASK64;
    h1 = (h1 + b) & MASK64;
    h2 = (h2 + c) & MASK64;
    h3 = (h3 + d) & MASK64;
    h4 = (h4 + e) & MASK64;
    h5 = (h5 + f) & MASK64;
    h6 = (h6 + g) & MASK64;
    h7 = (h7 + h) & MASK64;
  }

  const out = new Uint8Array(64);
  const outView = new DataView(out.buffer);
  outView.setBigUint64(0, h0, false);
  outView.setBigUint64(8, h1, false);
  outView.setBigUint64(16, h2, false);
  outView.setBigUint64(24, h3, false);
  outView.setBigUint64(32, h4, false);
  outView.setBigUint64(40, h5, false);
  outView.setBigUint64(48, h6, false);
  outView.setBigUint64(56, h7, false);
  return out;
}

// ---------------------------------------------------------------------------
// Pure-TypeScript RFC 8032 Ed25519 Signature Verification
// ---------------------------------------------------------------------------

const P = (1n << 255n) - 19n;
const L = (1n << 252n) + 27742317777372353535851937790883648493n;

function modP(a: bigint): bigint {
  const r = a % P;
  return r >= 0n ? r : r + P;
}

function modPow(base: bigint, exp: bigint, modulus: bigint): bigint {
  let result = 1n;
  let b = ((base % modulus) + modulus) % modulus;
  let e = exp;
  while (e > 0n) {
    if ((e & 1n) === 1n) {
      result = (result * b) % modulus;
    }
    b = (b * b) % modulus;
    e >>= 1n;
  }
  return result;
}

const D = modP(-121665n * modPow(121666n, P - 2n, P));
const SQRT_M1 = modPow(2n, (P - 1n) / 4n, P);

interface ExtPoint {
  X: bigint;
  Y: bigint;
  Z: bigint;
  T: bigint;
}

const IDENTITY_POINT: ExtPoint = { X: 0n, Y: 1n, Z: 1n, T: 0n };

const BASE_X = 15112221349535400772501151409588531511454012693041857206046113283949847762202n;
const BASE_Y = 46316835694926478169428394003475163141307993866256225615783033603165251855960n;
const BASE_POINT: ExtPoint = {
  X: BASE_X,
  Y: BASE_Y,
  Z: 1n,
  T: (BASE_X * BASE_Y) % P,
};

function pointAdd(p1: ExtPoint, p2: ExtPoint): ExtPoint {
  const a = (modP(p1.Y - p1.X) * modP(p2.Y - p2.X)) % P;
  const b = (modP(p1.Y + p1.X) * modP(p2.Y + p2.X)) % P;
  const c = (((p1.T * 2n) % P) * ((D * p2.T) % P)) % P;
  const d = (p1.Z * 2n * p2.Z) % P;
  const e = modP(b - a);
  const f = modP(d - c);
  const g = modP(d + c);
  const h = modP(b + a);
  return {
    X: (e * f) % P,
    Y: (g * h) % P,
    Z: (f * g) % P,
    T: (e * h) % P,
  };
}

function pointDouble(p: ExtPoint): ExtPoint {
  return pointAdd(p, p);
}

function mul8(p: ExtPoint): ExtPoint {
  return pointDouble(pointDouble(pointDouble(p)));
}

function scalarMul(scalar: bigint, point: ExtPoint): ExtPoint {
  let acc = IDENTITY_POINT;
  let cur = point;
  let s = scalar;
  while (s > 0n) {
    if ((s & 1n) === 1n) {
      acc = pointAdd(acc, cur);
    }
    s >>= 1n;
    if (s > 0n) {
      cur = pointDouble(cur);
    }
  }
  return acc;
}

function pointsEqual(p1: ExtPoint, p2: ExtPoint): boolean {
  if (p1.Z === 0n || p2.Z === 0n) return false;
  const xEq = modP(p1.X * p2.Z - p2.X * p1.Z) === 0n;
  const yEq = modP(p1.Y * p2.Z - p2.Y * p1.Z) === 0n;
  return xEq && yEq;
}

function decompressPoint(enc: Uint8Array): ExtPoint | null {
  if (enc.length !== 32) return null;
  const signBit = (enc[31] >> 7) & 1;

  let y = 0n;
  for (let i = 31; i >= 0; i--) {
    const byte = i === 31 ? enc[i] & 0x7f : enc[i];
    y = (y << 8n) | BigInt(byte);
  }
  if (y >= P) return null;

  const y2 = (y * y) % P;
  const u = modP(y2 - 1n);
  const v = modP(D * y2 + 1n);

  const v3 = (((v * v) % P) * v) % P;
  const v7 = (((v3 * v3) % P) * v) % P;
  const uv7 = (u * v7) % P;
  let x = (((u * v3) % P) * modPow(uv7, (P - 5n) / 8n, P)) % P;

  const vx2 = (v * ((x * x) % P)) % P;
  if (vx2 !== u) {
    if (vx2 === modP(-u)) {
      x = (x * SQRT_M1) % P;
    } else {
      return null;
    }
  }

  if (x === 0n && signBit === 1) {
    return null;
  }
  if ((x & 1n) !== BigInt(signBit)) {
    x = P - x;
  }

  return { X: x, Y: y, Z: 1n, T: (x * y) % P };
}

function leBytesToBigInt(bytes: Uint8Array): bigint {
  let res = 0n;
  for (let i = bytes.length - 1; i >= 0; i--) {
    res = (res << 8n) | BigInt(bytes[i]);
  }
  return res;
}

const PUBKEY_POINT_CACHE_MAX = 16;
const pubkeyPointCache = new Map<string, ExtPoint>();

/** Strict RFC 8032 Ed25519 signature verification without Node built-ins. */
export function verifyEd25519(
  publicKeyBytes: Uint8Array,
  message: Uint8Array,
  signatureBytes: Uint8Array,
): boolean {
  try {
    if (
      !(publicKeyBytes instanceof Uint8Array) ||
      !(message instanceof Uint8Array) ||
      !(signatureBytes instanceof Uint8Array)
    ) {
      return false;
    }
    if (publicKeyBytes.length !== 32 || signatureBytes.length !== 64) {
      return false;
    }

    const rBytes = signatureBytes.subarray(0, 32);
    const sBytes = signatureBytes.subarray(32, 64);

    const S = leBytesToBigInt(sBytes);
    if (S >= L) {
      return false;
    }

    const pubkeyHex = bytesToHex(publicKeyBytes);
    let A = pubkeyPointCache.get(pubkeyHex);
    if (A) {
      pubkeyPointCache.delete(pubkeyHex);
      pubkeyPointCache.set(pubkeyHex, A);
    } else {
      const decompressed = decompressPoint(publicKeyBytes);
      if (!decompressed) return false;
      A = decompressed;
      if (pubkeyPointCache.size >= PUBKEY_POINT_CACHE_MAX) {
        const oldestKey = pubkeyPointCache.keys().next().value;
        if (oldestKey !== undefined) {
          pubkeyPointCache.delete(oldestKey);
        }
      }
      pubkeyPointCache.set(pubkeyHex, A);
    }

    const R = decompressPoint(rBytes);
    if (!R) return false;

    const kInput = new Uint8Array(64 + message.length);
    kInput.set(rBytes, 0);
    kInput.set(publicKeyBytes, 32);
    kInput.set(message, 64);

    const k = leBytesToBigInt(sha512(kInput)) % L;

    const lhs = mul8(scalarMul(S, BASE_POINT));
    const rhs = mul8(pointAdd(R, scalarMul(k, A)));
    return pointsEqual(lhs, rhs);
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// Proof & Nonce Helpers
// ---------------------------------------------------------------------------

/** Generate a 32-byte CSPRNG client challenge nonce encoded as 64 lowercase hex characters. */
export function generateClientNonceHex(): string {
  const bytes = new Uint8Array(32);
  globalThis.crypto.getRandomValues(bytes);
  return bytesToHex(bytes);
}

/** Compute the 16-char lowercase key ID (first 8 bytes of SHA-256 over the 32-byte Ed25519 pubkey). */
export function computeKeyId(pubKeyHex: string): string {
  return sha256Hex(hexToBytes(pubKeyHex)).slice(0, 16);
}

/** Extract normalized lowercase host without port, matching `obsidian-hub::http::extract_host_without_port`. */
export function extractHostWithoutPort(rawUrl: string): string {
  const trimmed = rawUrl.trim();
  if (!trimmed) return "";

  try {
    const parsed = new URL(trimmed);
    let host = parsed.hostname.toLowerCase();
    if (host.includes(":") && !host.startsWith("[")) {
      host = `[${host}]`;
    }
    return host;
  } catch {
    if (trimmed.startsWith("[")) {
      const close = trimmed.indexOf("]");
      if (close > 0) {
        return `[${trimmed.slice(1, close).toLowerCase()}]`;
      }
    }
    const colonCount = (trimmed.match(/:/g) ?? []).length;
    if (colonCount === 1) {
      const idx = trimmed.indexOf(":");
      return trimmed.slice(0, idx).toLowerCase();
    }
    return trimmed.toLowerCase();
  }
}

const PROOF_TEXT_ENCODER = new TextEncoder();

/** Build the canonical `obsidian-mcp-hub-proof-v1` message matching Rust `identity::build_proof_message` verbatim. */
export function buildServerProofMessage(
  method: string,
  path: string,
  host: string,
  clientNonce: string,
  timestampSecs: string,
  bodyBytes: Uint8Array | null,
): Uint8Array {
  const methodUpper = method.trim().toUpperCase();
  const hostNorm = extractHostWithoutPort(host);
  const nonceNorm = clientNonce.trim().toLowerCase();
  const bodySha256Hex = bodyBytes !== null ? sha256Hex(bodyBytes) : "";
  const canonical = `obsidian-mcp-hub-proof-v1\n${methodUpper}\n${path}\n${hostNorm}\n${nonceNorm}\n${timestampSecs.trim()}\n${bodySha256Hex}`;
  return PROOF_TEXT_ENCODER.encode(canonical);
}
