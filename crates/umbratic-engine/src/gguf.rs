//! What a GGUF file says of the model in it, read from its header alone.
//!
//! The reader is bounded: it reads the header's key-value pairs and nothing after them, keeps only the few it needs,
//! caps every string it keeps and every count it is told, and steps over arrays (a tokenizer's 150,000 tokens) without
//! holding them. A file that is not a GGUF, is cut short, or tells sizes past its own end is not a model.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
/// More pairs than any model has: llama.cpp's own files have about 50.
const MOST_PAIRS: u64 = 1 << 16;
/// The longest key, and the longest string value kept: a name, an architecture, a size label.
const LONGEST_KEY: u64 = 1 << 16;
const LONGEST_KEPT: u64 = 1 << 12;
/// The most a header may take before the tensors: the largest tokenizers take tens of megabytes.
const MOST_HEADER: u64 = 512 << 20;

/// What a model's header says, as far as Umbratic uses it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    /// "qwen35moe", "llama".
    pub architecture: String,
    /// "Qwen3.6-35B-A3B", when the file names it.
    pub name: Option<String>,
    /// "35B-A3B", when it says.
    pub size_label: Option<String>,
    /// "Q4_K_M": what `general.file_type` says, when it is one llama.cpp names.
    pub quantization: Option<String>,
    /// The context the model was made for, in tokens.
    pub context: Option<u64>,
    pub layers: Option<u64>,
    pub heads: Option<u64>,
    pub kv_heads: Option<u64>,
    pub embedding: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    /// In a model that mixes attention with linear layers, every how many layers one attends (Qwen3.5 and later).
    pub full_attention_interval: Option<u64>,
    /// How many files a split model is in; 1 for one file.
    pub split_count: u64,
    /// "model", or "mmproj" for a vision projector, which is no model of its own.
    pub kind: Option<String>,
}

impl Header {
    /// Bytes of K and V a token takes at 16 bits, over the layers that attend: what the context costs per token.
    /// None when the header does not say enough to tell.
    pub fn kv_bytes_per_token(&self) -> Option<u64> {
        let layers = self.layers?;
        let attending = match self.full_attention_interval {
            Some(interval) if interval > 1 => layers.div_ceil(interval),
            _ => layers,
        };
        let heads = self.heads.unwrap_or(0);
        let head_size = match (self.embedding, heads) {
            (Some(embedding), heads) if heads > 0 => Some(embedding / heads),
            _ => None,
        };
        let key = self.key_length.or(head_size)?;
        let value = self.value_length.or(head_size)?;
        let kv_heads = self.kv_heads.or(self.heads)?;
        attending.checked_mul(kv_heads)?.checked_mul(key + value)?.checked_mul(2)
    }
}

/// Why a file is not a model, in words for the person.
pub type Refusal = String;

/// Reads the header of the GGUF at `path`.
pub fn read(path: &Path) -> Result<Header, Refusal> {
    let file = std::fs::File::open(path).map_err(|error| format!("It could not be read: {error}."))?;
    let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    read_from(BufReader::with_capacity(1 << 16, file), size)
}

/// Reads a header from `source`, a file of `size` bytes.
pub fn read_from<R: Read + Seek>(source: R, size: u64) -> Result<Header, Refusal> {
    let mut reader = Reader { source, size, at: 0 };
    reader.header().map_err(|why| match why {
        Bad::Short => "It is not a model: the file ends inside its header.".to_owned(),
        Bad::Said(why) => format!("It is not a model: {why}."),
        Bad::Read(error) => format!("It could not be read: {error}."),
    })
}

enum Bad {
    Short,
    Said(&'static str),
    Read(std::io::Error),
}

struct Reader<R> {
    source: R,
    size: u64,
    at: u64,
}

/// A value of the header, as far as it is kept.
enum Value {
    Number(u64),
    Text(String),
    Other,
}

impl<R: Read + Seek> Reader<R> {
    fn header(&mut self) -> Result<Header, Bad> {
        let mut magic = [0u8; 4];
        self.exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(Bad::Said("it is not a GGUF file"));
        }
        let version = self.u32()?;
        if !(2..=3).contains(&version) {
            return Err(Bad::Said("it is a GGUF of a version Umbratic does not read"));
        }
        let _tensors = self.u64()?;
        let pairs = self.u64()?;
        if pairs > MOST_PAIRS {
            return Err(Bad::Said("its header says it holds more than any model does"));
        }
        let mut header = Header { split_count: 1, ..Header::default() };
        let mut numbers: Vec<(String, u64)> = Vec::new();
        for _ in 0..pairs {
            let key = self.string(LONGEST_KEY)?.ok_or(Bad::Said("a key of its header is too long"))?;
            let kind = self.u32()?;
            let value = self.value(kind, &key)?;
            match value {
                Value::Text(text) => match key.as_str() {
                    "general.architecture" => header.architecture = text,
                    "general.name" => header.name = Some(text),
                    "general.size_label" => header.size_label = Some(text),
                    "general.type" => header.kind = Some(text),
                    _ => {}
                },
                Value::Number(number) => {
                    if key == "general.file_type" {
                        header.quantization = file_type(number).map(str::to_owned);
                    } else if key == "split.count" {
                        header.split_count = number.max(1);
                    } else {
                        numbers.push((key, number));
                    }
                }
                Value::Other => {}
            }
            if self.at > MOST_HEADER {
                return Err(Bad::Said("its header is larger than any model's"));
            }
        }
        if header.architecture.is_empty() {
            return Err(Bad::Said("its header does not say what kind of model it is"));
        }
        let arch = header.architecture.clone();
        let of = |name: &str| numbers.iter().find(|(key, _)| key.strip_prefix(&arch).and_then(|rest| rest.strip_prefix('.')) == Some(name)).map(|(_, n)| *n);
        header.context = of("context_length");
        header.layers = of("block_count");
        header.heads = of("attention.head_count");
        header.kv_heads = of("attention.head_count_kv");
        header.embedding = of("embedding_length");
        header.key_length = of("attention.key_length");
        header.value_length = of("attention.value_length");
        header.full_attention_interval = of("full_attention_interval");
        Ok(header)
    }

    fn value(&mut self, kind: u32, key: &str) -> Result<Value, Bad> {
        Ok(match kind {
            0 | 1 | 7 => Value::Number(u64::from(self.byte()?)),
            2 | 3 => Value::Number(u64::from(u16::from_le_bytes(self.array::<2>()?))),
            4 | 5 => Value::Number(u64::from(self.u32()?)),
            6 => {
                self.skip(4)?;
                Value::Other
            }
            10 | 11 => Value::Number(self.u64()?),
            12 => {
                self.skip(8)?;
                Value::Other
            }
            8 => {
                // Only the strings a model is told by are kept; the rest (a chat template) are stepped over.
                let kept = matches!(key, "general.architecture" | "general.name" | "general.size_label" | "general.type");
                match self.string(if kept { LONGEST_KEPT } else { 0 })? {
                    Some(text) if kept => Value::Text(text),
                    _ => Value::Other,
                }
            }
            9 => {
                let item = self.u32()?;
                let count = self.u64()?;
                self.skip_array(item, count, 0)?;
                Value::Other
            }
            _ => return Err(Bad::Said("its header holds a value of an unknown type")),
        })
    }

    /// Steps over an array, holding none of it. An array of arrays is followed one level down, as GGUF allows.
    fn skip_array(&mut self, item: u32, count: u64, depth: u32) -> Result<(), Bad> {
        let width = match item {
            0 | 1 | 7 => Some(1),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            _ => None,
        };
        if let Some(width) = width {
            let bytes = count.checked_mul(width).ok_or(Bad::Said("an array of its header is larger than the file"))?;
            return self.skip(bytes);
        }
        // Each item takes at least 8 bytes: a count larger than the rest of the file cannot be.
        if count > self.size.saturating_sub(self.at) / 8 {
            return Err(Bad::Said("an array of its header is larger than the file"));
        }
        match item {
            8 => {
                for _ in 0..count {
                    self.string(0)?;
                }
            }
            9 if depth == 0 => {
                for _ in 0..count {
                    let inner = self.u32()?;
                    let count = self.u64()?;
                    self.skip_array(inner, count, depth + 1)?;
                }
            }
            _ => return Err(Bad::Said("its header holds an array of an unknown type")),
        }
        Ok(())
    }

    /// A string: kept when it is at most `longest` bytes, else stepped over. None when it was stepped over.
    fn string(&mut self, longest: u64) -> Result<Option<String>, Bad> {
        let length = self.u64()?;
        if length > longest {
            self.skip(length)?;
            return Ok(None);
        }
        let mut bytes = vec![0u8; length as usize];
        self.exact(&mut bytes)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn skip(&mut self, bytes: u64) -> Result<(), Bad> {
        let to = self.at.checked_add(bytes).ok_or(Bad::Short)?;
        if to > self.size {
            return Err(Bad::Short);
        }
        if bytes <= 1 << 16 {
            // Read past, from what is buffered already: a seek would throw the buffer away.
            let read = std::io::copy(&mut (&mut self.source).take(bytes), &mut std::io::sink()).map_err(Bad::Read)?;
            if read != bytes {
                return Err(Bad::Short);
            }
        } else {
            let step = i64::try_from(bytes).map_err(|_| Bad::Short)?;
            self.source.seek(SeekFrom::Current(step)).map_err(Bad::Read)?;
        }
        self.at = to;
        Ok(())
    }

    fn exact(&mut self, into: &mut [u8]) -> Result<(), Bad> {
        if self.at + into.len() as u64 > self.size {
            return Err(Bad::Short);
        }
        self.source.read_exact(into).map_err(|error| if error.kind() == std::io::ErrorKind::UnexpectedEof { Bad::Short } else { Bad::Read(error) })?;
        self.at += into.len() as u64;
        Ok(())
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Bad> {
        let mut bytes = [0u8; N];
        self.exact(&mut bytes)?;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, Bad> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, Bad> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, Bad> {
        Ok(u64::from_le_bytes(self.array()?))
    }
}

/// llama.cpp's name of a `general.file_type`.
fn file_type(number: u64) -> Option<&'static str> {
    Some(match number {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4",
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// A GGUF header of these pairs, as llama.cpp writes one.
    pub(crate) struct Writer(pub Vec<u8>, u64);

    impl Writer {
        pub(crate) fn new() -> Writer {
            Writer(Vec::new(), 0)
        }
        fn string(&mut self, text: &str) {
            self.0.extend((text.len() as u64).to_le_bytes());
            self.0.extend(text.as_bytes());
        }
        pub(crate) fn text(mut self, key: &str, value: &str) -> Writer {
            self.string(key);
            self.0.extend(8u32.to_le_bytes());
            self.string(value);
            self.1 += 1;
            self
        }
        pub(crate) fn number(mut self, key: &str, value: u32) -> Writer {
            self.string(key);
            self.0.extend(4u32.to_le_bytes());
            self.0.extend(value.to_le_bytes());
            self.1 += 1;
            self
        }
        pub(crate) fn strings(mut self, key: &str, count: usize) -> Writer {
            self.string(key);
            self.0.extend(9u32.to_le_bytes());
            self.0.extend(8u32.to_le_bytes());
            self.0.extend((count as u64).to_le_bytes());
            for n in 0..count {
                self.string(&format!("token{n}"));
            }
            self.1 += 1;
            self
        }
        pub(crate) fn bytes(self) -> Vec<u8> {
            let mut out = MAGIC.to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out.extend(self.1.to_le_bytes());
            out.extend(self.0);
            out
        }
    }

    /// The header of a Qwen3.5 9B, as its GGUF says it.
    pub(crate) fn qwen() -> Writer {
        Writer::new()
            .text("general.architecture", "qwen35")
            .text("general.type", "model")
            .text("general.name", "Qwen3.5-9B")
            .text("general.size_label", "9B")
            .strings("tokenizer.ggml.tokens", 1000)
            .number("qwen35.block_count", 32)
            .number("qwen35.context_length", 262_144)
            .number("qwen35.embedding_length", 4096)
            .number("qwen35.attention.head_count", 16)
            .number("qwen35.attention.head_count_kv", 4)
            .number("qwen35.attention.key_length", 256)
            .number("qwen35.attention.value_length", 256)
            .number("qwen35.full_attention_interval", 4)
            .number("general.file_type", 15)
    }

    fn read_bytes(bytes: &[u8]) -> Result<Header, Refusal> {
        read_from(Cursor::new(bytes), bytes.len() as u64)
    }

    #[test]
    fn a_good_header_is_read() {
        let header = read_bytes(&qwen().bytes()).unwrap();
        assert_eq!(header.architecture, "qwen35");
        assert_eq!(header.name.as_deref(), Some("Qwen3.5-9B"));
        assert_eq!(header.size_label.as_deref(), Some("9B"));
        assert_eq!(header.quantization.as_deref(), Some("Q4_K_M"));
        assert_eq!(header.context, Some(262_144));
        assert_eq!(header.split_count, 1);
        // 8 of 32 layers attend, 4 KV heads, 256 + 256 per head, 2 bytes each.
        assert_eq!(header.kv_bytes_per_token(), Some(8 * 4 * 512 * 2));
        // Tensors and weights after the header do not matter.
        let mut longer = qwen().bytes();
        longer.extend([0u8; 4096]);
        assert_eq!(read_bytes(&longer).unwrap(), header);
    }

    #[test]
    fn a_cut_short_header_is_no_model() {
        let bytes = qwen().bytes();
        for cut in [0, 3, 10, 30, bytes.len() / 2, bytes.len() - 1] {
            let refused = read_bytes(&bytes[..cut]).unwrap_err();
            assert!(refused.starts_with("It is not a model"), "{cut}: {refused}");
        }
    }

    #[test]
    fn a_wrong_magic_is_no_model() {
        let mut bytes = qwen().bytes();
        bytes[..4].copy_from_slice(b"GGML");
        assert_eq!(read_bytes(&bytes).unwrap_err(), "It is not a model: it is not a GGUF file.");
        assert!(read_bytes(b"{\"not\": \"a model\"}").unwrap_err().contains("not a GGUF"));
        let mut old = qwen().bytes();
        old[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(read_bytes(&old).unwrap_err().contains("version"));
    }

    /// Sizes past the file's end are refused before anything of that size is held or read.
    #[test]
    fn oversized_counts_and_strings_are_refused_without_holding_them() {
        // Told of a string of an exabyte.
        let mut huge_string = MAGIC.to_vec();
        huge_string.extend(3u32.to_le_bytes());
        huge_string.extend(0u64.to_le_bytes());
        huge_string.extend(1u64.to_le_bytes());
        huge_string.extend((1u64 << 60).to_le_bytes());
        assert!(read_bytes(&huge_string).unwrap_err().contains("ends inside its header"));

        // Told of more pairs than any model has.
        let mut pairs = MAGIC.to_vec();
        pairs.extend(3u32.to_le_bytes());
        pairs.extend(0u64.to_le_bytes());
        pairs.extend(u64::MAX.to_le_bytes());
        assert!(read_bytes(&pairs).unwrap_err().contains("more than any model"));

        // An array of strings of an absurd count, and one of numbers that would overflow.
        for (item, count) in [(8u32, u64::MAX / 2), (10u32, u64::MAX / 4)] {
            let mut array = Writer::new().text("general.architecture", "llama").0;
            array.extend(5u64.to_le_bytes());
            array.extend(b"x.arr");
            array.extend(9u32.to_le_bytes());
            array.extend(item.to_le_bytes());
            array.extend(count.to_le_bytes());
            let mut bytes = MAGIC.to_vec();
            bytes.extend(3u32.to_le_bytes());
            bytes.extend(0u64.to_le_bytes());
            bytes.extend(2u64.to_le_bytes());
            bytes.extend(array);
            let refused = read_bytes(&bytes).unwrap_err();
            assert!(refused.contains("larger than the file") || refused.contains("ends inside"), "{refused}");
        }

        // A name longer than is kept is stepped over, not held.
        let long = "n".repeat(LONGEST_KEPT as usize + 1);
        let header = read_bytes(&qwen().text("general.name", &long).bytes()).unwrap();
        assert_eq!(header.name.as_deref(), Some("Qwen3.5-9B"));
    }

    #[test]
    fn a_header_without_an_architecture_is_no_model() {
        let bytes = Writer::new().text("general.name", "x").bytes();
        assert!(read_bytes(&bytes).unwrap_err().contains("what kind of model"));
    }

    /// The real files of a Mac's test runs, when they are there: `UMBRATIC_GGUF` names one.
    #[test]
    fn a_real_file_is_read_when_named() {
        let Ok(path) = std::env::var("UMBRATIC_GGUF") else { return };
        let started = std::time::Instant::now();
        let header = read(Path::new(&path)).unwrap();
        eprintln!("{header:?} in {:?}, {:?} bytes of KV a token", started.elapsed(), header.kv_bytes_per_token());
        assert!(header.context.is_some() && header.kv_bytes_per_token().is_some());
    }
}
