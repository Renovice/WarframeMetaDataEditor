use std::{env, fs, io};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() < 5 {
        eprintln!("Usage: rip-references EXE TEXT_FILE_OFFSET TEXT_RVA TEXT_SIZE TARGET_RVA...");
        std::process::exit(2);
    }
    let hex = |s: &str| usize::from_str_radix(s.trim_start_matches("0x"), 16);
    let numbers = args[1..]
        .iter()
        .map(|arg| hex(arg))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let (offset, rva, size) = (numbers[0], numbers[1], numbers[2]);
    let bytes = fs::read(&args[0])?;
    let text = bytes
        .get(offset..offset + size)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid .text range"))?;
    for (index, window) in text.windows(7).enumerate() {
        if !matches!(window[0], 0x48 | 0x4c)
            || !matches!(window[1], 0x8b | 0x8d | 0x89)
            || window[2] & 0xc7 != 5
        {
            continue;
        }
        let displacement = i32::from_le_bytes(window[3..].try_into().unwrap());
        let next = rva + index + 7;
        if let Some(target) = next
            .checked_add_signed(displacement as isize)
            .filter(|target| numbers[3..].contains(target))
        {
            println!("{:#x} -> {target:#x}", rva + index);
        }
    }
    for (index, window) in text.windows(5).enumerate() {
        if window[0] != 0xe8 {
            continue;
        }
        let displacement = i32::from_le_bytes(window[1..].try_into().unwrap());
        if let Some(target) = (rva + index + 5)
            .checked_add_signed(displacement as isize)
            .filter(|target| numbers[3..].contains(target))
        {
            println!("call {:#x} -> {target:#x}", rva + index);
        }
    }
    Ok(())
}
