use std::io;

pub fn kib(text: &str) -> io::Result<[u64; 3]> {
    let field = |key: &str| {
        let mut tokens = text
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("missing {key}")))?
            .split_whitespace();
        let value = tokens.next().and_then(|n| n.parse::<u64>().ok());
        match (value, tokens.next()) {
            (Some(n), Some("kB")) => Ok(n),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid {key}"),
            )),
        }
    };
    Ok([
        field("Rss:")?,
        field("Pss:")?,
        field("Private_Clean:")? + field("Private_Dirty:")?,
    ])
}
