import { describe, expect, test } from "bun:test";
import {
  buildServerProofMessage,
  bytesToHex,
  computeKeyId,
  extractHostWithoutPort,
  generateClientNonceHex,
  hexToBytes,
  sha512,
  verifyEd25519,
} from "../src/crypto";

describe("crypto (pure-TS FIPS 180-4 SHA-512 + RFC 8032 Ed25519)", () => {
  test("hexToBytes and bytesToHex enforce strict hex encoding", () => {
    const raw = new Uint8Array([0x00, 0x0f, 0xa5, 0xff]);
    expect(bytesToHex(raw)).toBe("000fa5ff");
    expect(hexToBytes("000FA5ff")).toEqual(raw);
    expect(hexToBytes("")).toEqual(new Uint8Array(0));

    expect(() => hexToBytes("abc")).toThrow();
    expect(() => hexToBytes("0x00")).toThrow();
    expect(() => hexToBytes("zzzz")).toThrow();
    expect(() => hexToBytes("00 11")).toThrow();
  });

  test("sha512 matches official FIPS 180-4 test vectors", () => {
    const enc = new TextEncoder();

    expect(bytesToHex(sha512(enc.encode("")))).toBe(
      "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce" +
        "47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
    );

    expect(bytesToHex(sha512(enc.encode("abc")))).toBe(
      "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a" +
        "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
    );

    expect(
      bytesToHex(
        sha512(
          enc.encode(
            "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno" +
              "ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
          ),
        ),
      ),
    ).toBe(
      "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018" +
        "501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
    );
  });

  test("verifyEd25519 passes official RFC 8032 §7.1 Test Vectors 1, 2, and 3", () => {
    // Test Vector 1 (empty message)
    const pk1 = hexToBytes("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    const msg1 = hexToBytes("");
    const sig1 = hexToBytes(
      "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155" +
        "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    );
    expect(verifyEd25519(pk1, msg1, sig1)).toBe(true);

    // Test Vector 2 (1-byte message 0x72)
    const pk2 = hexToBytes("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
    const msg2 = hexToBytes("72");
    const sig2 = hexToBytes(
      "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da" +
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    );
    expect(verifyEd25519(pk2, msg2, sig2)).toBe(true);

    // Test Vector 3 (2-byte message 0xaf82)
    const pk3 = hexToBytes("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025");
    const msg3 = hexToBytes("af82");
    const sig3 = hexToBytes(
      "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac" +
        "18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
    );
    expect(verifyEd25519(pk3, msg3, sig3)).toBe(true);
  });

  test("verifyEd25519 rejects tampered message, tampered signature, wrong pubkey, and non-canonical S >= L", () => {
    const pk = hexToBytes("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025");
    const msg = hexToBytes("af82");
    const sig = hexToBytes(
      "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac" +
        "18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
    );

    // Tampered message
    expect(verifyEd25519(pk, hexToBytes("af83"), sig)).toBe(false);

    // Tampered signature (R byte and S byte)
    const badSigR = new Uint8Array(sig);
    badSigR[0] ^= 0x01;
    expect(verifyEd25519(pk, msg, badSigR)).toBe(false);

    const badSigS = new Uint8Array(sig);
    badSigS[32] ^= 0x01;
    expect(verifyEd25519(pk, msg, badSigS)).toBe(false);

    // Wrong public key (Vector 1 pk with Vector 3 sig)
    const wrongPk = hexToBytes("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    expect(verifyEd25519(wrongPk, msg, sig)).toBe(false);

    // Non-canonical S == L (must be rejected to prevent malleability)
    const L = (1n << 252n) + 27742317777372353535851937790883648493n;
    const sigWithL = new Uint8Array(sig);
    let tmp = L;
    for (let i = 0; i < 32; i++) {
      sigWithL[32 + i] = Number(tmp & 0xffn);
      tmp >>= 8n;
    }
    expect(verifyEd25519(pk, msg, sigWithL)).toBe(false);

    // Non-canonical S = L + 1
    const sigWithLPlus1 = new Uint8Array(sigWithL);
    sigWithLPlus1[32] = (sigWithLPlus1[32] + 1) & 0xff;
    expect(verifyEd25519(pk, msg, sigWithLPlus1)).toBe(false);

    // Invalid lengths
    expect(verifyEd25519(pk.subarray(0, 31), msg, sig)).toBe(false);
    expect(verifyEd25519(pk, msg, sig.subarray(0, 63))).toBe(false);
  });

  test("nonce, keyId, host extraction, and canonical proof message formatting", () => {
    const n1 = generateClientNonceHex();
    const n2 = generateClientNonceHex();
    expect(n1).toMatch(/^[0-9a-f]{64}$/);
    expect(n2).toMatch(/^[0-9a-f]{64}$/);
    expect(n1).not.toBe(n2);

    const pkHex = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    expect(computeKeyId(pkHex)).toMatch(/^[0-9a-f]{16}$/);

    expect(extractHostWithoutPort("https://Mac-Mini.Tail.TS.Net:8443/mcp")).toBe(
      "mac-mini.tail.ts.net",
    );
    expect(extractHostWithoutPort("http://127.0.0.1:8787/health")).toBe("127.0.0.1");
    expect(extractHostWithoutPort("http://[::1]:8787/mcp")).toBe("[::1]");

    const body = new TextEncoder().encode('{"ok":true}');
    const msgWithBody = new TextDecoder().decode(
      buildServerProofMessage(
        "post",
        "/mcp",
        "https://Mac-Mini.Tail.TS.Net:443/mcp",
        "AABBCCDD00112233445566778899AABB",
        "1760000000",
        body,
      ),
    );
    const lines = msgWithBody.split("\n");
    expect(lines[0]).toBe("obsidian-mcp-hub-proof-v1");
    expect(lines[1]).toBe("POST");
    expect(lines[2]).toBe("/mcp");
    expect(lines[3]).toBe("mac-mini.tail.ts.net");
    expect(lines[4]).toBe("aabbccdd00112233445566778899aabb");
    expect(lines[5]).toBe("1760000000");
    expect(lines[6]).toMatch(/^[0-9a-f]{64}$/);

    const sseMsg = new TextDecoder().decode(
      buildServerProofMessage("get", "/mcp", "http://localhost:8787/mcp", "abcd", "1760000000", null),
    );
    expect(sseMsg.endsWith("\n1760000000\n")).toBe(true);
  });
});
