//! Re-encodes BER framing as DER, so a PKCS #12 file whose outer structure uses indefinite lengths can be read.
//!
//! Only the framing changes: lengths become definite and constructed strings become primitive. Primitive contents stay
//! byte for byte, so encrypted data and the input of the MAC keep their bytes.
//!
//! Contents of OCTET STRINGs stay opaque. A file that also stores the AuthenticatedSafe inside the data OCTET STRING
//! as BER is not converted, because the MAC covers those bytes.

/// The deepest nesting accepted. PKCS #12 files nest far less.
const MAX_DEPTH: usize = 64;

/// Universal tags of the string types that DER requires to be primitive.
fn is_string_tag(tag: u32) -> bool {
    matches!(tag, 3 | 4 | 12 | 18 | 19 | 20 | 21 | 22 | 25 | 26 | 27 | 28 | 30)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.data.get(self.pos + ahead).copied()
    }

    fn take(&mut self) -> Result<u8, &'static str> {
        let byte = self.peek(0).ok_or("the input ends inside an element")?;
        self.pos += 1;
        Ok(byte)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(len).ok_or("a length overflows")?;
        let bytes = self.data.get(self.pos..end).ok_or("the input ends inside content")?;
        self.pos = end;
        Ok(bytes)
    }
}

enum Length {
    Definite(usize),
    Indefinite,
}

fn read_length(reader: &mut Reader) -> Result<Length, &'static str> {
    let first = reader.take()?;
    match first {
        0x80 => Ok(Length::Indefinite),
        first if first < 0x80 => Ok(Length::Definite(first as usize)),
        first => {
            let count = (first & 0x7f) as usize;
            if count > 8 || count > std::mem::size_of::<usize>() {
                return Err("a length uses too many octets");
            }
            let mut len = 0usize;
            for _ in 0..count {
                len = len.checked_mul(256).ok_or("a length overflows")?;
                len += reader.take()? as usize;
            }
            Ok(Length::Definite(len))
        }
    }
}

fn write_length(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
        return;
    }
    let bytes = len.to_be_bytes();
    let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(bytes.len() - 1);
    let count = bytes.len() - first;
    out.push(0x80 | count as u8);
    out.extend_from_slice(&bytes[first..]);
}

fn write_element(tag: &[u8], content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(tag.len() + 5 + content.len());
    out.extend_from_slice(tag);
    write_length(&mut out, content.len());
    out.extend_from_slice(content);
    out
}

/// Reads the tag of a string segment inside a constructed string. It must be a universal string of the same type.
fn string_segment(reader: &mut Reader, tag: u32, depth: usize) -> Result<Vec<u8>, &'static str> {
    if depth >= MAX_DEPTH {
        return Err("the nesting is too deep");
    }
    let first = reader.take()?;
    if first & 0xc0 != 0 {
        return Err("a string segment has a class other than universal");
    }
    if first & 0x1f == 0x1f {
        return Err("a string segment has a high tag number");
    }
    if u32::from(first & 0x1f) != tag {
        return Err("a string segment has a different type");
    }
    let constructed = first & 0x20 != 0;
    let len = read_length(reader)?;
    flatten_string(reader, tag, constructed, len, depth)
}

/// Returns the primitive content of a string value, joining the segments of a constructed one.
fn flatten_string(reader: &mut Reader, tag: u32, constructed: bool, len: Length, depth: usize) -> Result<Vec<u8>, &'static str> {
    if !constructed {
        let Length::Definite(len) = len else {
            return Err("a primitive value has an indefinite length");
        };
        let content = reader.bytes(len)?;
        if tag == 3 {
            check_bit_string(content)?;
        }
        return Ok(content.to_vec());
    }

    let end = match len {
        Length::Definite(len) => Some(reader.pos.checked_add(len).ok_or("a length overflows")?),
        Length::Indefinite => None,
    };
    let mut segments: Vec<Vec<u8>> = Vec::new();
    loop {
        match end {
            Some(end) if reader.pos == end => break,
            Some(end) if reader.pos > end => return Err("a string segment crosses the end of its parent"),
            _ if end.is_none() && reader.peek(0) == Some(0) && reader.peek(1) == Some(0) => {
                reader.pos += 2;
                break;
            }
            _ => {}
        }
        if end.is_none() && reader.pos + 2 > reader.data.len() {
            return Err("the input ends before the end-of-contents octets");
        }
        segments.push(string_segment(reader, tag, depth + 1)?);
    }

    if tag != 3 {
        return Ok(segments.concat());
    }

    // BIT STRING: each segment starts with the number of unused bits in its last octet. Only the last segment may have
    // unused bits, and the joined value keeps that count.
    let count = segments.len();
    if count == 0 {
        return Err("a constructed BIT STRING has no segments");
    }
    let mut body_all = Vec::new();
    let mut last_unused = 0u8;
    for (index, segment) in segments.iter().enumerate() {
        let (unused, body) = segment.split_first().ok_or("a BIT STRING segment is empty")?;
        if *unused > 7 {
            return Err("a BIT STRING segment has more than seven unused bits");
        }
        let last = index + 1 == count;
        if last {
            if body.is_empty() && *unused != 0 {
                return Err("the last BIT STRING segment has unused bits but no content");
            }
            if let Some(byte) = body.last()
                && *unused > 0
                && byte & ((1 << *unused) - 1) != 0
            {
                return Err("the unused bits of a BIT STRING are not zero");
            }
            last_unused = *unused;
        } else if *unused != 0 {
            return Err("a BIT STRING segment that is not the last has unused bits");
        }
        body_all.extend_from_slice(body);
    }
    let mut out = Vec::with_capacity(1 + body_all.len());
    out.push(last_unused);
    out.extend_from_slice(&body_all);
    Ok(out)
}

/// A primitive BIT STRING starts with its count of unused bits, at most seven, and those bits are zero.
fn check_bit_string(content: &[u8]) -> Result<(), &'static str> {
    let Some((unused, body)) = content.split_first() else {
        return Err("a BIT STRING is empty");
    };
    if *unused > 7 {
        return Err("a BIT STRING has more than seven unused bits");
    }
    if *unused > 0 {
        match body.last() {
            Some(byte) if byte & ((1 << *unused) - 1) != 0 => return Err("the unused bits of a BIT STRING are not zero"),
            None => return Err("a BIT STRING has unused bits but no content"),
            _ => {}
        }
    }
    Ok(())
}

/// Returns one converted element: its tag bytes, definite length and content.
fn convert_element(reader: &mut Reader, depth: usize) -> Result<Vec<u8>, &'static str> {
    if depth >= MAX_DEPTH {
        return Err("the nesting is too deep");
    }
    let start = reader.pos;
    let first = reader.take()?;
    if first == 0x00 {
        return Err("an end-of-contents octet stands where an element starts");
    }
    let constructed = first & 0x20 != 0;
    let universal = first & 0xc0 == 0;
    let tag = if first & 0x1f == 0x1f {
        let mut tag = 0u32;
        let mut leading = true;
        loop {
            let byte = reader.take()?;
            if leading && byte == 0x80 {
                return Err("a tag number is not minimal");
            }
            leading = false;
            if tag > 0x00ff_ffff {
                return Err("a tag number is too large");
            }
            tag = (tag << 7) | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
        }
        if tag < 31 {
            return Err("a tag number is not minimal");
        }
        tag
    } else {
        u32::from(first & 0x1f)
    };
    let tag_bytes = reader.data[start..reader.pos].to_vec();
    let len = read_length(reader)?;

    if universal && is_string_tag(tag) {
        let content = flatten_string(reader, tag, constructed, len, depth)?;
        let mut primitive = tag_bytes;
        primitive[0] &= !0x20;
        return Ok(write_element(&primitive, &content));
    }

    match (constructed, len) {
        (false, Length::Indefinite) => Err("a primitive value has an indefinite length"),
        (false, Length::Definite(len)) => {
            let content = reader.bytes(len)?;
            Ok(write_element(&tag_bytes, content))
        }
        (true, Length::Definite(len)) => {
            let end = reader.pos.checked_add(len).ok_or("a length overflows")?;
            if end > reader.data.len() {
                return Err("the input ends inside content");
            }
            let mut content = Vec::new();
            while reader.pos < end {
                content.extend_from_slice(&convert_element(reader, depth + 1)?);
                if reader.pos > end {
                    return Err("an element crosses the end of its parent");
                }
            }
            Ok(write_element(&tag_bytes, &content))
        }
        (true, Length::Indefinite) => {
            let mut content = Vec::new();
            loop {
                match (reader.peek(0), reader.peek(1)) {
                    (Some(0), Some(0)) => {
                        reader.pos += 2;
                        break;
                    }
                    (Some(0), _) => return Err("an end-of-contents octet is followed by another octet"),
                    (None, _) | (_, None) => return Err("the input ends before the end-of-contents octets"),
                    _ => content.extend_from_slice(&convert_element(reader, depth + 1)?),
                }
            }
            Ok(write_element(&tag_bytes, &content))
        }
    }
}

/// Returns the input with definite lengths. Fails for input that is not one BER element, or that is malformed.
pub(crate) fn to_der(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut reader = Reader { data: input, pos: 0 };
    let out = convert_element(&mut reader, 0)?;
    if reader.pos != input.len() {
        return Err("data follows the top-level element");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_stays_unchanged() {
        let der = [0x30, 0x06, 0x02, 0x01, 0x05, 0x04, 0x01, b'a'];
        assert_eq!(to_der(&der).unwrap(), der);
    }

    #[test]
    fn indefinite_lengths_become_definite() {
        // SEQUENCE { INTEGER 3, SEQUENCE { OCTET STRING "abc" } } with both sequences indefinite.
        let ber = [0x30, 0x80, 0x02, 0x01, 0x03, 0x30, 0x80, 0x04, 0x03, b'a', b'b', b'c', 0, 0, 0, 0];
        let der = [0x30, 0x0a, 0x02, 0x01, 0x03, 0x30, 0x05, 0x04, 0x03, b'a', b'b', b'c'];
        assert_eq!(to_der(&ber).unwrap(), der);
    }

    #[test]
    fn a_constructed_octet_string_is_joined() {
        let ber = [0x24, 0x80, 0x04, 0x02, b'a', b'b', 0x24, 0x80, 0x04, 0x01, b'c', 0, 0, 0, 0];
        let der = [0x04, 0x03, b'a', b'b', b'c'];
        assert_eq!(to_der(&ber).unwrap(), der);
    }

    #[test]
    fn a_constructed_bit_string_is_joined() {
        // 0xff, then 2 bits (10) from the last segment: ten bits in two octets, six unused.
        let ber = [0x23, 0x80, 0x03, 0x02, 0x00, 0xff, 0x03, 0x02, 0x06, 0x80, 0, 0];
        let der = [0x03, 0x03, 0x06, 0xff, 0x80];
        assert_eq!(to_der(&ber).unwrap(), der);
    }

    #[test]
    fn a_nested_constructed_bit_string_is_joined() {
        let ber = [0x23, 0x80, 0x23, 0x80, 0x03, 0x02, 0x00, 0xff, 0x03, 0x02, 0x06, 0x80, 0, 0, 0, 0];
        let der = [0x03, 0x03, 0x06, 0xff, 0x80];
        assert_eq!(to_der(&ber).unwrap(), der);
    }

    #[test]
    fn a_constructed_utf8_string_is_joined() {
        let ber = [0x2c, 0x80, 0x0c, 0x02, b'h', b'i', 0x0c, 0x02, b'!', b'!', 0, 0];
        let der = [0x0c, 0x04, b'h', b'i', b'!', b'!'];
        assert_eq!(to_der(&ber).unwrap(), der);
    }

    #[test]
    fn a_child_that_crosses_its_parent_is_rejected() {
        // The OCTET STRING claims five bytes inside a SEQUENCE that has room for three.
        assert!(to_der(&[0x30, 0x03, 0x04, 0x05, b'a', b'b', b'c', b'd', b'e']).is_err());
    }

    #[test]
    fn malformed_input_is_rejected() {
        // primitive with indefinite length
        assert!(to_der(&[0x04, 0x80, b'a', b'b', 0, 0]).is_err());
        // truncated content
        assert!(to_der(&[0x30, 0x05, 0x04, 0x01, b'a']).is_err());
        // missing end-of-contents
        assert!(to_der(&[0x30, 0x80, 0x04, 0x01, b'a']).is_err());
        // trailing bytes
        assert!(to_der(&[0x30, 0x00, 0x00, 0x00]).is_err());
        // a BIT STRING segment with unused bits before the last one
        assert!(to_der(&[0x23, 0x80, 0x03, 0x02, 0x01, 0x80, 0x03, 0x02, 0x00, 0xff, 0, 0]).is_err());
        // a string segment of another type
        assert!(to_der(&[0x24, 0x80, 0x02, 0x01, 0x01, 0, 0]).is_err());
        // a BIT STRING with more than seven unused bits
        assert!(to_der(&[0x03, 0x02, 0x08, 0x00]).is_err());
        // a BIT STRING whose unused bits are not zero
        assert!(to_der(&[0x03, 0x02, 0x01, 0x01]).is_err());
        // the second end-of-contents octet is not zero
        assert!(to_der(&[0x30, 0x80, 0x04, 0x01, b'a', 0x00, 0x05]).is_err());
        // a high tag number with a leading zero group
        assert!(to_der(&[0x1f, 0x80, 0x20, 0x00]).is_err());
        // empty input
        assert!(to_der(&[]).is_err());
    }

    #[test]
    fn deep_nesting_is_rejected() {
        let mut ber = vec![0x30, 0x80];
        for _ in 0..(MAX_DEPTH + 1) {
            ber.extend_from_slice(&[0x30, 0x80]);
        }
        ber.resize(ber.len() + MAX_DEPTH + 2, 0);
        assert!(to_der(&ber).is_err());
    }

    #[test]
    fn a_long_length_is_written_in_its_shortest_form() {
        let mut content = vec![b'x'; 200];
        let mut ber = vec![0x04, 0x82, 0x00, 0xc8];
        ber.append(&mut content);
        let der = to_der(&ber).unwrap();
        assert_eq!(&der[..3], &[0x04, 0x81, 0xc8]);
        assert_eq!(der.len(), 3 + 200);
    }
}
