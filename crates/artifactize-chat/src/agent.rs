//! Chat turn and native conversation records.
mod direct;
pub(crate) use direct::{
    Prompt as ChatPrompt, TURN_TIMEOUT as CHAT_TURN_TIMEOUT, turn as chat_turn,
};
pub mod session;
pub use artifactize_provider::llm::error;
/// UUID length and position of the version bits (RFC 9562).
const UUID_BYTES: usize = 16;
const UUID_VERSION_BYTE: usize = 6;
const UUID_VERSION_KEEP: u8 = 0x0f;
/// Version 4: random bits (RFC 9562, section 5.4).
const UUID_VERSION_4: u8 = 0x40;
/// The byte whose two high bits hold the variant (RFC 9562, section 4.1).
const UUID_VARIANT_BYTE: usize = 8;
/// Keep the low six bits of the variant byte; the high two become the variant.
const UUID_VARIANT_KEEP: u8 = 0x3f;
/// The RFC 9562 variant, binary 10.
const UUID_VARIANT_RFC: u8 = 0x80;
/// Where the hyphens fall in the 32 hexadecimal digits: the 8-4-4-4-12 groups of the
/// textual form (RFC 9562, section 4).
const UUID_GROUP_ENDS: [usize; 4] = [8, 12, 16, 20];

/// A random version 4 UUID in its lowercase hyphenated form.
pub(crate) fn uuid() -> Result<String, String> {
    let mut bytes = [0_u8; UUID_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot obtain secure randomness.".to_owned())?;
    bytes[UUID_VERSION_BYTE] = (bytes[UUID_VERSION_BYTE] & UUID_VERSION_KEEP) | UUID_VERSION_4;
    bytes[UUID_VARIANT_BYTE] = (bytes[UUID_VARIANT_BYTE] & UUID_VARIANT_KEEP) | UUID_VARIANT_RFC;
    let mut text = String::with_capacity(UUID_BYTES * 2 + UUID_GROUP_ENDS.len());
    for (index, byte) in bytes.iter().enumerate() {
        if UUID_GROUP_ENDS.contains(&(index * 2)) {
            text.push('-');
        }
        text.push_str(&format!("{byte:02x}"));
    }
    Ok(text)
}
