//! An address, or a subnet of them, written one way whatever way it was typed, as Node's
//! `NetworkAddressBlockUtil` (`Common/Utils/NetworkTraffic/NetworkAddressBlock.ts`) writes it:
//! an IPv4 address dotted, an IPv6 address compressed in lower case (RFC 5952), a subnet as its
//! first address and its length ("10.18.167.35/24" is "10.18.167.0/24"), and an IPv4 address an
//! IPv6 one maps (`::ffff:10.0.0.5`) as that IPv4 address.

use ou_model_hooks::js;
use std::net::{IpAddr, Ipv6Addr};

/// The longest text a block is read from (`MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH`).
pub const MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH: usize = 100;

/// An address's family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddressFamily {
    /// IPv4: two groups of 16 bits, 32 bits in all.
    V4,
    /// IPv6: eight groups of 16 bits, 128 bits in all.
    V6,
}

impl AddressFamily {
    /// How many bits an address of the family has: the length of a block of one address.
    pub const fn bits(self) -> u32 {
        match self {
            Self::V4 => 32,
            Self::V6 => 128,
        }
    }
}

/// An address or a subnet (Node's `NetworkAddressBlock`). In order, IPv4 comes before IPv6, then
/// the lower first address, and a subnet before what is in it
/// (`compareSecurityBlocklistFeedBlocks`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NetworkAddressBlock {
    /// Its family.
    pub family: AddressFamily,
    /// Its first address as groups of 16 bits: 2 for IPv4, 8 for IPv6.
    pub groups: Vec<u16>,
    /// How many leading bits every address of it shares (32 or 128: one address).
    pub prefix_length: u32,
    /// As it is kept and shown.
    pub text: String,
}

/// Whether `text` is ASCII digits, one at least (Node's `isDigits`).
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// An address as its family and groups, or `None` when it is not one (Node's `readAddress`):
/// surrounding white space is forgiven; a zone ("fe80::1%eth0"), a port or a name is not an
/// address. What Node's `IP.isIP` takes, without a zone, is what the standard library's parser
/// takes: dotted IPv4 with no leading zeros, and every text form of RFC 4291.
pub fn read_address(value: &str) -> Option<(AddressFamily, Vec<u16>)> {
    let text = js::trim(value);
    if text.is_empty()
        || js::length(text) > MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH
        || text.contains('%')
    {
        return None;
    }
    match text.parse::<IpAddr>().ok()? {
        IpAddr::V4(address) => {
            let [a, b, c, d] = address.octets();
            Some((
                AddressFamily::V4,
                vec![u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])],
            ))
        }
        IpAddr::V6(address) => {
            let groups = address.segments();
            Some(if is_ipv4_mapped(&groups) {
                (AddressFamily::V4, groups[6..].to_vec())
            } else {
                (AddressFamily::V6, groups.to_vec())
            })
        }
    }
}

/// `::ffff:a.b.c.d`: five groups of zeros, then `ffff`.
fn is_ipv4_mapped(groups: &[u16; 8]) -> bool {
    groups[..5].iter().all(|group| *group == 0) && groups[5] == 0xffff
}

/// An address written the one way blocks are, or `None` when it is not one (Node's
/// `canonicalAddress`).
pub fn canonical_address(value: &str) -> Option<String> {
    let (family, groups) = read_address(value)?;
    Some(groups_text(family, &groups))
}

/// The groups as an address is written: dotted for IPv4, RFC 5952 for IPv6.
fn groups_text(family: AddressFamily, groups: &[u16]) -> String {
    match family {
        AddressFamily::V4 => groups
            .iter()
            .flat_map(|group| group.to_be_bytes())
            .map(|octet| octet.to_string())
            .collect::<Vec<_>>()
            .join("."),
        AddressFamily::V6 => compressed_ipv6(groups),
    }
}

/// Eight groups as RFC 5952 writes them (Node's `IpCanonicalUtil.canonicalizeIpv6`): lower-case
/// hex without leading zeros, the longest run of two or more zero groups - the leftmost of
/// equal runs - as `::`. Never the dotted tail the standard library writes for a mapped address.
fn compressed_ipv6(groups: &[u16]) -> String {
    let (mut best_start, mut best_length) = (0, 0);
    let mut run_start = 0;
    let mut run_length = 0;
    for (index, group) in groups.iter().enumerate() {
        if *group == 0 {
            if run_length == 0 {
                run_start = index;
            }
            run_length += 1;
            if run_length > best_length {
                best_start = run_start;
                best_length = run_length;
            }
        } else {
            run_length = 0;
        }
    }
    let hex = |part: &[u16]| {
        part.iter()
            .map(|group| format!("{group:x}"))
            .collect::<Vec<_>>()
            .join(":")
    };
    if best_length >= 2 {
        format!(
            "{}::{}",
            hex(&groups[..best_start]),
            hex(&groups[best_start + best_length..])
        )
    } else {
        hex(groups)
    }
}

/// The block of the first `prefix_length` bits of `groups`, as it is kept and shown: an address, or
/// a subnet as its first address and its length.
fn block_text(family: AddressFamily, groups: &[u16], prefix_length: u32) -> String {
    let address = groups_text(family, &mask_groups(groups, prefix_length));
    if prefix_length == family.bits() {
        address
    } else {
        format!("{address}/{prefix_length}")
    }
}

/// The first `prefix_length` bits of the groups kept, the rest cleared (Node's `maskGroups`).
fn mask_groups(groups: &[u16], prefix_length: u32) -> Vec<u16> {
    groups
        .iter()
        .zip(0u32..)
        .map(|(group, index)| {
            let bits_before = index * 16;
            if prefix_length >= bits_before + 16 {
                *group
            } else if prefix_length <= bits_before {
                0
            } else {
                let kept = prefix_length - bits_before;
                group & (0xffff_u16 << (16 - kept))
            }
        })
        .collect()
}

/// "10.0.0.5", "10.18.167.0/24", "2001:db8::/32" as a block, or `None` when the text is neither
/// an address nor a subnet (Node's `parse`). A subnet's length is a whole number of bits the
/// family has; a mapped address with a length is an IPv6 subnet.
pub fn parse(value: &str) -> Option<NetworkAddressBlock> {
    let text = js::trim(value);
    if text.is_empty() || js::length(text) > MAX_NETWORK_ADDRESS_BLOCK_TEXT_LENGTH {
        return None;
    }
    let (address_text, prefix_text) = match text.split_once('/') {
        Some((_, rest)) if rest.contains('/') => return None,
        Some((address, prefix)) => (address, Some(js::trim(prefix))),
        None => (text, None),
    };
    let is_mapped_subnet =
        prefix_text.is_some() && js::trim(address_text).to_lowercase().contains("::ffff:");
    let (family, groups) = match read_address(address_text)? {
        (AddressFamily::V4, _) if is_mapped_subnet => {
            let address = js::trim(address_text).parse::<Ipv6Addr>().ok()?;
            (AddressFamily::V6, address.segments().to_vec())
        }
        read => read,
    };
    let max_prefix = family.bits();
    let prefix_length = match prefix_text {
        None => max_prefix,
        Some(prefix) => {
            if !is_digits(prefix) || prefix.len() > 3 {
                return None;
            }
            let length = prefix.parse::<u32>().ok()?;
            if length > max_prefix {
                return None;
            }
            length
        }
    };
    Some(NetworkAddressBlock {
        family,
        groups: mask_groups(&groups, prefix_length),
        prefix_length,
        text: block_text(family, &groups, prefix_length),
    })
}

/// Whether the block is one address rather than a subnet (Node's `isSingleAddress`).
pub fn is_single_address(block: &NetworkAddressBlock) -> bool {
    block.prefix_length == block.family.bits()
}

/// The subnets of these lengths an address is in, each written as a block is (Node's
/// `subnetsHolding`, #11518): what ranges kept by their text - a threat intel feed's - are
/// looked up by, "198.51.100.77" being in "198.51.100.0/24" and in "198.51.0.0/16". The lengths
/// are each family's own (`v4`, `v6`); one the family has not, or given twice, is left out, and
/// there is none for what is not one address. An IPv4-mapped address is the IPv4 address it maps.
pub fn subnets_holding(address: &str, v4: &[u32], v6: &[u32]) -> Vec<NetworkAddressBlock> {
    let Some((family, groups)) = read_address(address) else {
        return Vec::new();
    };
    let max_prefix = family.bits();
    let lengths = match family {
        AddressFamily::V4 => v4,
        AddressFamily::V6 => v6,
    };
    let mut seen: Vec<u32> = Vec::new();
    let mut blocks = Vec::new();
    for &prefix_length in lengths {
        if prefix_length > max_prefix || seen.contains(&prefix_length) {
            continue;
        }
        seen.push(prefix_length);
        blocks.push(NetworkAddressBlock {
            family,
            groups: mask_groups(&groups, prefix_length),
            prefix_length,
            text: block_text(family, &groups, prefix_length),
        });
    }
    blocks
}

/// The text of every block that holds `block`: each subnet around it, the widest first, and
/// itself. What the blocks a project keeps by their text are asked for by, however many they are.
pub fn texts_holding(block: &NetworkAddressBlock) -> Vec<String> {
    (0..=block.prefix_length)
        .map(|prefix_length| block_text(block.family, &block.groups, prefix_length))
        .collect()
}

/// Whether every address of `inner` is in `outer`: the same family, a subnet at least as long,
/// and its first address in `outer`; a block holds itself (Node's `containsBlock`).
pub fn contains_block(outer: &NetworkAddressBlock, inner: &NetworkAddressBlock) -> bool {
    outer.family == inner.family
        && inner.prefix_length >= outer.prefix_length
        && mask_groups(&inner.groups, outer.prefix_length) == outer.groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_in_the_subnets_of_the_lengths_asked_for() {
        let texts = |address: &str, v4: &[u32], v6: &[u32]| -> Vec<String> {
            subnets_holding(address, v4, v6)
                .into_iter()
                .map(|block| block.text)
                .collect()
        };
        assert_eq!(
            texts("198.51.100.77", &[24, 16, 24, 33, 32], &[48]),
            ["198.51.100.0/24", "198.51.0.0/16", "198.51.100.77"]
        );
        assert_eq!(
            texts("::ffff:198.51.100.77", &[24], &[96]),
            ["198.51.100.0/24"]
        );
        assert_eq!(
            texts("2001:DB8:1:2::9", &[24], &[48, 129]),
            ["2001:db8:1::/48"]
        );
        assert!(texts("db-1.acme.example", &[24], &[48]).is_empty());
        assert!(texts("198.51.100.0/24", &[16], &[]).is_empty());
    }

    fn text(value: &str) -> Option<String> {
        parse(value).map(|block| block.text)
    }

    /// The texts name the blocks that hold it and no other: an address, a subnet, an IPv6 one, an
    /// IPv4 address written as an IPv6 one.
    #[test]
    fn the_blocks_that_hold_one_are_named_by_their_texts() -> Result<(), String> {
        for (value, count, some) in [
            (
                "198.51.100.77",
                33,
                ["0.0.0.0/0", "198.51.100.64/26", "198.51.100.77"],
            ),
            (
                "10.18.167.0/24",
                25,
                ["0.0.0.0/0", "10.0.0.0/8", "10.18.167.0/24"],
            ),
            (
                "2001:db8:1::9",
                129,
                ["::/0", "2001:db8::/32", "2001:db8:1::9"],
            ),
            (
                "::ffff:10.0.0.5",
                33,
                ["0.0.0.0/0", "10.0.0.0/8", "10.0.0.5"],
            ),
        ] {
            let block = parse(value).ok_or(format!("{value} is a block"))?;
            let texts = texts_holding(&block);
            assert_eq!(texts.len(), count, "{value}");
            for text in some {
                assert!(texts.contains(&text.to_string()), "{text} holds {value}");
            }
            for text in &texts {
                let outer = parse(text).ok_or(format!("{text} is a block"))?;
                assert_eq!(&outer.text, text, "a block is written as it is kept");
                assert!(contains_block(&outer, &block), "{text} holds {value}");
            }
        }
        Ok(())
    }

    #[test]
    fn an_address_is_written_one_way() {
        assert_eq!(
            canonical_address("10.18.167.35").as_deref(),
            Some("10.18.167.35")
        );
        assert_eq!(
            canonical_address("  10.0.0.5\t").as_deref(),
            Some("10.0.0.5")
        );
        assert_eq!(canonical_address("0.0.0.0").as_deref(), Some("0.0.0.0"));
        assert_eq!(
            canonical_address("2001:0db8:0000:0000:0000:0000:0000:0005").as_deref(),
            Some("2001:db8::5")
        );
        assert_eq!(
            canonical_address("2001:db8:0:0:1:0:0:1").as_deref(),
            Some("2001:db8::1:0:0:1")
        );
        assert_eq!(canonical_address("FE80::1").as_deref(), Some("fe80::1"));
        assert_eq!(canonical_address("::").as_deref(), Some("::"));
        assert_eq!(canonical_address("::1").as_deref(), Some("::1"));
        assert_eq!(
            canonical_address("1:0:2:3:4:5:6:7").as_deref(),
            Some("1:0:2:3:4:5:6:7")
        );
        assert_eq!(
            canonical_address("::ffff:10.0.0.5").as_deref(),
            Some("10.0.0.5")
        );
        assert_eq!(
            canonical_address("::FFFF:a00:5").as_deref(),
            Some("10.0.0.5")
        );
        for refused in [
            "",
            "01.2.3.4",
            "fe80::1%eth0",
            "10.0.0.5:443",
            "fileserver-01",
        ] {
            assert_eq!(canonical_address(refused), None, "{refused}");
        }
        assert_eq!(canonical_address(&"1".repeat(101)), None);
    }

    #[test]
    fn a_subnet_is_its_first_address_and_its_length() {
        assert_eq!(text("10.0.0.5").as_deref(), Some("10.0.0.5"));
        assert_eq!(text("10.18.167.35/24").as_deref(), Some("10.18.167.0/24"));
        assert_eq!(text(" 10.18.167.35/24 ").as_deref(), Some("10.18.167.0/24"));
        assert_eq!(text("10.18.167.35 / 24").as_deref(), Some("10.18.167.0/24"));
        assert_eq!(
            text("10.18.167.200/25").as_deref(),
            Some("10.18.167.128/25")
        );
        assert_eq!(text("172.16.5.4/12").as_deref(), Some("172.16.0.0/12"));
        assert_eq!(text("10.1.2.3/0").as_deref(), Some("0.0.0.0/0"));
        assert_eq!(text("10.0.0.5/32").as_deref(), Some("10.0.0.5"));
        assert_eq!(text("2001:db8::5/128").as_deref(), Some("2001:db8::5"));
        assert_eq!(text("2001:db8:1::/48").as_deref(), Some("2001:db8:1::/48"));
        assert_eq!(
            text("2001:db8:abcd:12ff::/52").as_deref(),
            Some("2001:db8:abcd:1000::/52")
        );
        assert_eq!(text("2001:0DB8:0001:0000::/48"), text("2001:db8:1::/48"));
        assert_eq!(text("::ffff:10.0.0.5").as_deref(), Some("10.0.0.5"));
        let mapped = parse("::ffff:10.0.0.0/120");
        assert_eq!(
            mapped.as_ref().map(|block| block.family),
            Some(AddressFamily::V6)
        );
        assert_eq!(
            mapped.map(|block| block.text).as_deref(),
            Some("::ffff:a00:0/120")
        );
        assert!(parse("10.0.0.5").is_some_and(|block| is_single_address(&block)));
        assert!(parse("10.0.0.0/8").is_some_and(|block| !is_single_address(&block)));
    }

    #[test]
    fn anything_else_is_refused() {
        for value in [
            "",
            "fileserver-01",
            "fileserver-01/24",
            "10.0.0.0/33",
            "2001:db8::/129",
            "10.0.0.0/-1",
            "10.0.0.0/2a",
            "10.0.0.0/",
            "10.0.0.0/0024",
            "10.0.0.0/24/8",
            "/24",
            "fe80::1%eth0/64",
            "10.0.0.1-10.0.0.9",
            "10.0.0.5:443",
            "0:0:0:0:0:ffff:10.0.0.0/120",
        ] {
            assert_eq!(parse(value), None, "{value}");
        }
        assert_eq!(parse(&format!("10.0.0.0/{}", "0".repeat(100))), None);
    }

    #[test]
    fn a_subnet_holds_the_narrower_blocks_inside_it() -> Result<(), String> {
        let block = |value: &str| parse(value).ok_or(format!("{value} is a block"));
        assert!(contains_block(
            &block("10.0.0.0/8")?,
            &block("10.18.167.0/24")?
        ));
        assert!(contains_block(
            &block("10.18.167.0/24")?,
            &block("10.18.167.35")?
        ));
        assert!(contains_block(
            &block("2001:db8::/32")?,
            &block("2001:db8:1::/48")?
        ));
        assert!(contains_block(&block("10.0.0.5")?, &block("10.0.0.5")?));
        assert!(!contains_block(
            &block("10.18.167.0/24")?,
            &block("10.0.0.0/8")?
        ));
        assert!(!contains_block(
            &block("10.18.167.0/24")?,
            &block("10.18.168.1")?
        ));
        assert!(!contains_block(
            &block("0.0.0.0/0")?,
            &block("2001:db8::1")?
        ));
        Ok(())
    }
}
