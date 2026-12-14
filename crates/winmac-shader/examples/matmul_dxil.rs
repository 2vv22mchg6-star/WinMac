use std::io::{Read, Write};
use winmac_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};

fn main() -> Result<(), String> {
    let mut cache = Vec::new();
    std::io::stdin()
        .take(66594)
        .read_to_end(&mut cache)
        .map_err(|err| err.to_string())?;
    let end = 66540;
    let expected = 0xe78e489732c0cf68u64;
    if cache.len() != 66593
        || &cache[..8] != b"VSH2\x07\0\0\0"
        || u32::from_le_bytes(cache[8..12].try_into().unwrap()) as usize != end - 12
    {
        return Err("Unexpected VSH2 header".into());
    }
    let root = RootLayout {
        params: vec![
            Param {
                kind: ParamKind::Constants { dwords: 8 },
                register: 0,
                space: 0,
                visibility: Visibility::All,
            },
            Param {
                kind: ParamKind::Srv,
                register: 255,
                space: 1,
                visibility: Visibility::All,
            },
        ],
        samplers: vec![],
        flags: RootLayout::flags_for(true),
    };
    let program = with_root_signature(&cache[12..end], &root.serialize())?;
    let hash = program.iter().fold(1469598103934665603u64, |value, byte| {
        (value ^ u64::from(*byte)).wrapping_mul(1099511628211)
    });
    if hash != expected {
        return Err(format!("Unexpected MatMul DXIL fingerprint {hash:016x}"));
    }
    std::io::stdout()
        .write_all(&program)
        .map_err(|err| err.to_string())
}
