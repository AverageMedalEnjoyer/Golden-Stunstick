//! Minimal ZIP reader for a BSP's embedded pakfile: stored, deflated and LZMA (method 14)
//! entries, which is everything bspzip writes.

use super::bin::{Bin, FResult, err};

#[derive(Clone, Debug)]
pub struct ZipEntry {
    /// path as stored (forward slashes)
    pub name: String,
    pub method: u16,
    pub compressed_size: usize,
    pub size: usize,
    /// offset of the local file header
    pub header_offset: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Zip {
    pub data: Vec<u8>,
    pub entries: Vec<ZipEntry>,
}

/// Raw LZMA stream with a 5-byte properties header (lc/lp/pb byte + dictionary size).
pub fn lzma_decode(props: &[u8], stream: &[u8], size: usize) -> FResult<Vec<u8>> {
    use std::io::Read;
    if props.len() < 5 {
        return err("LZMA properties are truncated");
    }
    let dict = u32::from_le_bytes([props[1], props[2], props[3], props[4]]).max(4096);
    let mut r = lzma_rust2::LzmaReader::new_with_props(stream, size as u64, props[0], dict, None).map_err(|e| super::bin::FormatError(format!("LZMA: {e}")))?;
    let mut out = Vec::with_capacity(size);
    r.read_to_end(&mut out).map_err(|e| super::bin::FormatError(format!("LZMA: {e}")))?;
    if out.len() != size {
        return err(format!("LZMA: {} bytes decoded, {size} expected", out.len()));
    }
    Ok(out)
}

impl Zip {
    pub fn parse(data: Vec<u8>) -> FResult<Zip> {
        if data.is_empty() {
            return Ok(Zip::default());
        }
        let b = Bin::new(&data);
        // end of central directory: scan back over a comment of up to 64 KiB
        let min = data.len().saturating_sub(22 + 65535);
        let mut eocd = None;
        let mut i = data.len().saturating_sub(22);
        loop {
            if b.u32(i)? == 0x0605_4b50 {
                eocd = Some(i);
                break;
            }
            if i == min {
                break;
            }
            i -= 1;
        }
        let Some(eocd) = eocd else { return err("pakfile: no ZIP end-of-directory record") };
        let count = b.u16(eocd + 10)? as usize;
        let mut p = b.u32(eocd + 16)? as usize;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if b.u32(p)? != 0x0201_4b50 {
                return err("pakfile: bad ZIP directory entry");
            }
            let method = b.u16(p + 10)?;
            let compressed_size = b.u32(p + 20)? as usize;
            let size = b.u32(p + 24)? as usize;
            let name_len = b.u16(p + 28)? as usize;
            let extra_len = b.u16(p + 30)? as usize;
            let comment_len = b.u16(p + 32)? as usize;
            let header_offset = b.u32(p + 42)? as usize;
            let name = String::from_utf8_lossy(b.bytes(p + 46, name_len)?).replace('\\', "/");
            entries.push(ZipEntry { name, method, compressed_size, size, header_offset });
            p += 46 + name_len + extra_len + comment_len;
        }
        Ok(Zip { data, entries })
    }

    pub fn find(&self, name: &str) -> Option<&ZipEntry> {
        let n = name.replace('\\', "/");
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(&n))
    }

    pub fn read(&self, e: &ZipEntry) -> FResult<Vec<u8>> {
        let b = Bin::new(&self.data);
        let h = e.header_offset;
        if b.u32(h)? != 0x0403_4b50 {
            return err(format!("pakfile: bad local header for {}", e.name));
        }
        let start = h + 30 + b.u16(h + 26)? as usize + b.u16(h + 28)? as usize;
        let raw = b.bytes(start, e.compressed_size)?;
        match e.method {
            0 => Ok(raw.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec(raw).map_err(|x| super::bin::FormatError(format!("pakfile: inflate {}: {x:?}", e.name))),
            14 => {
                // 2 bytes LZMA SDK version, 2 bytes properties size, properties, stream
                let psize = Bin::new(raw).u16(2)? as usize;
                let props = raw.get(4..4 + psize).ok_or_else(|| super::bin::FormatError("pakfile: truncated LZMA entry".into()))?;
                lzma_decode(props, &raw[4 + psize..], e.size)
            }
            m => err(format!("pakfile: {} uses unsupported compression method {m}", e.name)),
        }
    }

    pub fn read_name(&self, name: &str) -> Option<Vec<u8>> {
        self.find(name).and_then(|e| self.read(e).ok())
    }
}
