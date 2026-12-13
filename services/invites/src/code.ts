// Room codes: 8 Crockford base32 characters (40 bits). Must match the Rust side.

export const ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
export const CODE_LENGTH = 8;

const CANONICAL = /^[0-9ABCDEFGHJKMNPQRSTVWXYZ]{8}$/;

/** Canonical form (uppercase, no hyphen), or null when the input is not a code. */
export function normaliseCode(input: string): string | null {
  const code = input
    .trim()
    .replaceAll("-", "")
    .toUpperCase()
    .replace(/[IL]/g, "1")
    .replaceAll("O", "0");
  return CANONICAL.test(code) ? code : null;
}

/** `K7MP4XQR` -> `K7MP-4XQR`. */
export function displayCode(code: string): string {
  return `${code.slice(0, 4)}-${code.slice(4)}`;
}

/** 40 random bits, 5 per character, so every character is uniform. */
export function generateCode(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(5));
  let bits = 0n;
  for (const byte of bytes) bits = (bits << 8n) | BigInt(byte);
  let code = "";
  for (let i = CODE_LENGTH - 1; i >= 0; i--) {
    code += ALPHABET[Number((bits >> BigInt(i * 5)) & 31n)];
  }
  return code;
}
