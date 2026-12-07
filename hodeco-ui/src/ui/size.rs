//! Shared byte-size parsing and formatting for catalog editors.

use hodeco_contract::utils::Size;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SizeUnit {
    Bytes,
    Kibibytes,
    Mebibytes,
    Gibibytes,
    Tebibytes,
}

impl SizeUnit {
    pub(crate) const ALL: [Self; 5] = [
        Self::Bytes,
        Self::Kibibytes,
        Self::Mebibytes,
        Self::Gibibytes,
        Self::Tebibytes,
    ];

    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Self::Bytes => "B",
            Self::Kibibytes => "KiB",
            Self::Mebibytes => "MiB",
            Self::Gibibytes => "GiB",
            Self::Tebibytes => "TiB",
        }
    }

    pub(crate) const fn bytes(self) -> u64 {
        match self {
            Self::Bytes => 1,
            Self::Kibibytes => 1024,
            Self::Mebibytes => 1024 * 1024,
            Self::Gibibytes => 1024 * 1024 * 1024,
            Self::Tebibytes => 1024 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SizeParts {
    pub(crate) amount: u64,
    pub(crate) unit: SizeUnit,
}

pub(crate) fn parse_parts(value: &str) -> Option<SizeParts> {
    let value = value.trim();
    for unit in SizeUnit::ALL.into_iter().rev() {
        if let Some(amount) = value.strip_suffix(unit.suffix())
            && let Ok(amount) = amount.trim().parse::<u64>()
        {
            return Some(SizeParts { amount, unit });
        }
    }

    let bytes = value.parse::<Size>().ok()?.as_bytes();
    if bytes == 0 {
        return Some(SizeParts {
            amount: 0,
            unit: SizeUnit::Bytes,
        });
    }
    for unit in SizeUnit::ALL.into_iter().rev() {
        if bytes.is_multiple_of(unit.bytes()) {
            return Some(SizeParts {
                amount: bytes / unit.bytes(),
                unit,
            });
        }
    }
    None
}

pub(crate) fn format(parts: SizeParts) -> String {
    format!("{} {}", parts.amount, parts.unit.suffix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_suffixes_and_normalizes_zero() {
        assert_eq!(
            parse_parts("2 MiB").map(|parts| (parts.amount, parts.unit)),
            Some((2, SizeUnit::Mebibytes))
        );
        assert_eq!(
            parse_parts("0").map(|parts| (parts.amount, parts.unit)),
            Some((0, SizeUnit::Bytes))
        );
        assert_eq!(
            parse_parts("1048576").map(|parts| (parts.amount, parts.unit)),
            Some((1, SizeUnit::Mebibytes))
        );
        assert!(parse_parts("not a size").is_none());
    }
}
