//! Deserialization from Java Edition, unnamed network, and Bedrock NBT.

use std::borrow::Cow;
use std::io::{Cursor, Seek, SeekFrom};

use crate::{Error, io};
use io::Read;

/// Result type returned by NBT deserialization operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Byte source used by NBT read helpers.
///
/// Implementations may return borrowed strings and byte arrays when the
/// underlying storage permits it.
pub trait NbtDataSource<'a> {
    /// Reads one unsigned byte.
    fn read_u8(&mut self) -> Result<u8>;
    /// Fills `buf` with bytes from the source.
    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<()>;
    /// Moves the current position by `offset` bytes.
    fn seek_relative(&mut self, offset: i64) -> Result<()>;
    /// Reads and decodes a string payload of `len` bytes.
    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>>;
    /// Reads a byte-array payload of `len` elements.
    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>>;
    /// Reads `len` ZigZag-encoded LEB128 32-bit signed integers.
    fn read_var_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        let mut values = Vec::with_capacity(len.min(4096));
        for _ in 0..len {
            let value = read_var_u32(|| self.read_u8())?;
            values.push(decode_zigzag_i32(value));
        }
        Ok(values)
    }
    /// Reads `len` ZigZag-encoded LEB128 64-bit signed integers.
    fn read_var_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        let mut values = Vec::with_capacity(len.min(4096));
        for _ in 0..len {
            let value = read_var_u64(|| self.read_u8())?;
            values.push(decode_zigzag_i64(value));
        }
        Ok(values)
    }
}

fn read_var_u32(mut read_byte: impl FnMut() -> Result<u8>) -> Result<u32> {
    let mut value = 0;
    for i in 0..5 {
        let byte = read_byte()?;
        value |= (u32::from(byte) & 0x7F) << (i * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::VarIntTooLarge)
}

fn read_var_u64(mut read_byte: impl FnMut() -> Result<u8>) -> Result<u64> {
    let mut value = 0;
    for i in 0..10 {
        let byte = read_byte()?;
        value |= (u64::from(byte) & 0x7F) << (i * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::VarLongTooLarge)
}

const fn decode_zigzag_i32(value: u32) -> i32 {
    ((value >> 1) as i32) ^ -((value as i32) & 1)
}

const fn decode_zigzag_i64(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value as i64) & 1)
}

fn unexpected_eof() -> Error {
    Error::Incomplete(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "unexpected EOF",
    ))
}

fn read_var_i32_array_from_slice(
    data: &[u8],
    position: &mut usize,
    len: usize,
) -> Result<Vec<i32>> {
    let mut values = Vec::with_capacity(len);
    for _ in 0..len {
        let value = read_var_u32(|| {
            let byte = data.get(*position).copied().ok_or_else(unexpected_eof)?;
            *position += 1;
            Ok(byte)
        })?;
        values.push(decode_zigzag_i32(value));
    }
    Ok(values)
}

fn read_var_i64_array_from_slice(
    data: &[u8],
    position: &mut usize,
    len: usize,
) -> Result<Vec<i64>> {
    let mut values = Vec::with_capacity(len);
    for _ in 0..len {
        let value = read_var_u64(|| {
            let byte = data.get(*position).copied().ok_or_else(unexpected_eof)?;
            *position += 1;
            Ok(byte)
        })?;
        values.push(decode_zigzag_i64(value));
    }
    Ok(values)
}

/// Adapts a [`Read`] and [`Seek`] stream into an [`NbtDataSource`].
pub struct NbtStreamReader<R>(
    /// Wrapped input stream.
    pub R,
);

impl<'a, R: Read + Seek> NbtDataSource<'a> for NbtStreamReader<R> {
    fn read_u8(&mut self) -> Result<u8> {
        let mut buf = [0u8; 1];
        self.0.read_exact(&mut buf).map_err(Error::Incomplete)?;
        Ok(buf[0])
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<()> {
        self.0.read_exact(buf).map_err(Error::Incomplete)
    }

    fn seek_relative(&mut self, offset: i64) -> Result<()> {
        self.0
            .seek(SeekFrom::Current(offset))
            .map_err(Error::Incomplete)?;
        Ok(())
    }

    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>> {
        let mut buf = vec![0u8; len];
        self.0.read_exact(&mut buf).map_err(Error::Incomplete)?;
        let string = crate::cesu8::from_java_cesu8(&buf)?;
        Ok(Cow::Owned(string.into_owned()))
    }

    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        let mut buf = Vec::with_capacity(len.min(READ_STEP));
        while buf.len() < len {
            let start = buf.len();
            buf.resize(start + (len - start).min(READ_STEP), 0u8);
            self.0
                .read_exact(&mut buf[start..])
                .map_err(Error::Incomplete)?;
        }
        let i8_buf: Vec<i8> = buf.into_iter().map(|b| b as i8).collect();
        Ok(Cow::Owned(i8_buf))
    }
}

impl<'a> NbtDataSource<'a> for Cursor<&'a [u8]> {
    fn read_u8(&mut self) -> Result<u8> {
        let mut buf = [0u8; 1];
        self.read_exact(&mut buf).map_err(Error::Incomplete)?;
        Ok(buf[0])
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<()> {
        self.read_exact(buf).map_err(Error::Incomplete)
    }

    fn seek_relative(&mut self, offset: i64) -> Result<()> {
        self.seek(SeekFrom::Current(offset))
            .map_err(Error::Incomplete)?;
        Ok(())
    }

    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>> {
        let pos = self.position() as usize;
        let data_len = self.get_ref().len();
        if pos + len > data_len {
            return Err(Error::Incomplete(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            )));
        }
        self.set_position((pos + len) as u64);
        let data = self.get_ref();
        let slice = &data[pos..pos + len];
        crate::cesu8::from_java_cesu8(slice)
    }

    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        let pos = self.position() as usize;
        let data_len = self.get_ref().len();
        if pos + len > data_len {
            return Err(Error::Incomplete(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            )));
        }
        self.set_position((pos + len) as u64);
        let data = self.get_ref();
        let slice = &data[pos..pos + len];
        // SAFETY: `slice` is a valid byte slice of length `len`. `u8` and `i8` have identical size, alignment (1 byte), and valid value representations.
        let i8_slice = unsafe { std::slice::from_raw_parts(slice.as_ptr().cast::<i8>(), len) };
        Ok(Cow::Borrowed(i8_slice))
    }

    fn read_var_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        let mut position = self.position() as usize;
        let result = read_var_i32_array_from_slice(self.get_ref(), &mut position, len);
        self.set_position(position as u64);
        result
    }

    fn read_var_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        let mut position = self.position() as usize;
        let result = read_var_i64_array_from_slice(self.get_ref(), &mut position, len);
        self.set_position(position as u64);
        result
    }
}

impl<'a, S: NbtDataSource<'a> + ?Sized> NbtDataSource<'a> for &mut S {
    fn read_u8(&mut self) -> Result<u8> {
        (**self).read_u8()
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<()> {
        (**self).read_bytes(buf)
    }
    fn seek_relative(&mut self, offset: i64) -> Result<()> {
        (**self).seek_relative(offset)
    }
    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>> {
        (**self).read_string(len)
    }
    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        (**self).read_byte_array(len)
    }
    fn read_var_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        (**self).read_var_i32_array(len)
    }
    fn read_var_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        (**self).read_var_i64_array(len)
    }
}

impl<'a> NbtDataSource<'a> for Cursor<Vec<u8>> {
    fn read_u8(&mut self) -> Result<u8> {
        let mut buf = [0u8; 1];
        self.read_exact(&mut buf).map_err(Error::Incomplete)?;
        Ok(buf[0])
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<()> {
        self.read_exact(buf).map_err(Error::Incomplete)
    }

    fn seek_relative(&mut self, offset: i64) -> Result<()> {
        self.seek(SeekFrom::Current(offset))
            .map_err(Error::Incomplete)?;
        Ok(())
    }

    fn read_string(&mut self, len: usize) -> Result<Cow<'a, str>> {
        let pos = self.position() as usize;
        let data_len = self.get_ref().len();
        if pos + len > data_len {
            return Err(Error::Incomplete(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            )));
        }
        self.set_position((pos + len) as u64);
        let data = self.get_ref();
        let slice = &data[pos..pos + len];
        let string = crate::cesu8::from_java_cesu8(slice)?;
        Ok(Cow::Owned(string.into_owned()))
    }

    fn read_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        let pos = self.position() as usize;
        let data_len = self.get_ref().len();
        if pos + len > data_len {
            return Err(Error::Incomplete(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            )));
        }
        self.set_position((pos + len) as u64);
        let data = self.get_ref();
        let slice = &data[pos..pos + len];
        // SAFETY: `slice` is a valid byte slice of length `len`. `u8` and `i8` have identical size, alignment (1 byte), and valid value representations.
        let i8_slice = unsafe { std::slice::from_raw_parts(slice.as_ptr().cast::<i8>(), len) };
        Ok(Cow::Owned(i8_slice.to_vec()))
    }

    fn read_var_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        let mut position = self.position() as usize;
        let result = read_var_i32_array_from_slice(self.get_ref(), &mut position, len);
        self.set_position(position as u64);
        result
    }

    fn read_var_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        let mut position = self.position() as usize;
        let result = read_var_i64_array_from_slice(self.get_ref(), &mut position, len);
        self.set_position(position as u64);
        result
    }
}

/// Format-specific primitive reader used by the NBT parser.
pub trait NbtReadHelper<'a> {
    /// Underlying byte source.
    type Reader: NbtDataSource<'a>;

    /// Returns the underlying byte source.
    fn reader(&mut self) -> &mut Self::Reader;

    /// The most elements of a list or an array that this reader accepts.
    fn max_array_length(&self) -> usize {
        crate::MAX_ARRAY_LENGTH
    }

    /// Advances by `count` bytes.
    fn skip_bytes(&mut self, count: i64) -> Result<()> {
        self.reader().seek_relative(count)
    }
    /// Advances past an unsigned byte.
    fn skip_u8(&mut self) -> Result<()> {
        self.skip_bytes(1)
    }
    /// Advances past a signed byte.
    fn skip_i8(&mut self) -> Result<()> {
        self.skip_bytes(1)
    }
    /// Advances past a 16-bit signed integer.
    fn skip_i16(&mut self) -> Result<()> {
        self.skip_bytes(2)
    }
    /// Advances past a 32-bit signed integer.
    fn skip_i32(&mut self) -> Result<()> {
        self.skip_bytes(4)
    }
    /// Advances past a 64-bit signed integer.
    fn skip_i64(&mut self) -> Result<()> {
        self.skip_bytes(8)
    }
    /// Advances past a 32-bit floating-point number.
    fn skip_f32(&mut self) -> Result<()> {
        self.skip_bytes(4)
    }
    /// Advances past a 64-bit floating-point number.
    fn skip_f64(&mut self) -> Result<()> {
        self.skip_bytes(8)
    }
    /// Advances past a length-prefixed string.
    fn skip_string(&mut self) -> Result<()>;

    /// Reads an unsigned byte.
    fn get_u8(&mut self) -> Result<u8>;
    /// Reads a signed byte.
    fn get_i8(&mut self) -> Result<i8>;
    /// Reads a 16-bit signed integer.
    fn get_i16(&mut self) -> Result<i16>;
    /// Reads a 32-bit signed integer.
    fn get_i32(&mut self) -> Result<i32>;
    /// Reads a 64-bit signed integer.
    fn get_i64(&mut self) -> Result<i64>;
    /// Reads an array of 32-bit signed integers.
    fn get_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        let mut values = Vec::with_capacity(len.min(4096));
        for _ in 0..len {
            values.push(self.get_i32()?);
        }
        Ok(values)
    }
    /// Reads an array of 64-bit signed integers.
    fn get_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        let mut values = Vec::with_capacity(len.min(4096));
        for _ in 0..len {
            values.push(self.get_i64()?);
        }
        Ok(values)
    }
    /// Reads a 32-bit floating-point number.
    fn get_f32(&mut self) -> Result<f32>;
    /// Reads a 64-bit floating-point number.
    fn get_f64(&mut self) -> Result<f64>;
    /// Reads a length-prefixed string.
    fn get_string(&mut self) -> Result<Cow<'a, str>>;
    /// Reads a byte array with the supplied element count.
    fn get_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>>;
}

/// Reads Java Edition NBT primitives using big-endian numeric encoding.
pub struct NbtReadHelperJava<D> {
    reader: D,
    max_array_length: usize,
}

impl<D> NbtReadHelperJava<D> {
    /// Creates a Java Edition reader over `r`, which can hold data from the network: a list or an
    /// array has at most [`crate::MAX_ARRAY_LENGTH`] elements.
    pub const fn new(r: D) -> Self {
        Self {
            reader: r,
            max_array_length: crate::MAX_ARRAY_LENGTH,
        }
    }

    /// Creates a Java Edition reader over the content of a saved file.
    ///
    /// It has no element limit, as vanilla reads its files with `NbtAccounter.unlimitedHeap`. The
    /// writer has none either, so a limit here would refuse data that this server saved.
    pub const fn from_file(r: D) -> Self {
        Self {
            reader: r,
            max_array_length: usize::MAX,
        }
    }
}

/// The most elements that a reader reserves or reads at once. A longer array grows with the data
/// that is really there, so a broken length costs no memory.
const READ_STEP: usize = crate::MAX_ARRAY_LENGTH;

/// Reads Bedrock network NBT primitives using little-endian and variable-length encoding.
pub struct NbtReadHelperBedrock<D> {
    reader: D,
}

impl<D> NbtReadHelperBedrock<D> {
    /// Creates a Bedrock network reader over `r`.
    pub const fn new(r: D) -> Self {
        Self { reader: r }
    }
}

impl<'a, D: NbtDataSource<'a>> NbtReadHelperJava<D> {
    fn get_string_len(&mut self) -> Result<u16> {
        let mut buf = [0u8; 2];
        self.reader.read_bytes(&mut buf)?;
        Ok(u16::from_be_bytes(buf))
    }
}

impl<'a, D: NbtDataSource<'a>> NbtReadHelper<'a> for NbtReadHelperJava<D> {
    type Reader = D;

    fn reader(&mut self) -> &mut D {
        &mut self.reader
    }

    fn max_array_length(&self) -> usize {
        self.max_array_length
    }

    fn skip_string(&mut self) -> Result<()> {
        let len = self.get_string_len()? as i64;
        self.skip_bytes(len)
    }

    fn get_u8(&mut self) -> Result<u8> {
        self.reader.read_u8()
    }
    fn get_i8(&mut self) -> Result<i8> {
        Ok(self.reader.read_u8()? as i8)
    }
    fn get_i16(&mut self) -> Result<i16> {
        let mut buf = [0u8; 2];
        self.reader.read_bytes(&mut buf)?;
        Ok(i16::from_be_bytes(buf))
    }
    fn get_i32(&mut self) -> Result<i32> {
        let mut buf = [0u8; 4];
        self.reader.read_bytes(&mut buf)?;
        Ok(i32::from_be_bytes(buf))
    }
    fn get_i64(&mut self) -> Result<i64> {
        let mut buf = [0u8; 8];
        self.reader.read_bytes(&mut buf)?;
        Ok(i64::from_be_bytes(buf))
    }
    fn get_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        let mut values = Vec::<i32>::with_capacity(len.min(READ_STEP));
        while values.len() < len {
            let start = values.len();
            let step = (len - start).min(READ_STEP);
            values.reserve(step);
            let spare = values.spare_capacity_mut().as_mut_ptr().cast::<u8>();
            // SAFETY: The vector has spare capacity for `step` elements, and `u8` accepts every
            // bit pattern. Its length does not include them until the read succeeds.
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(spare, step * std::mem::size_of::<i32>()) };
            self.reader.read_bytes(bytes)?;
            // SAFETY: Every byte of these `step` elements was initialized by `read_bytes`, and
            // every bit pattern is a valid `i32`.
            unsafe { values.set_len(start + step) };
        }
        for value in &mut values {
            *value = value.to_be();
        }
        Ok(values)
    }
    fn get_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        let mut values = Vec::<i64>::with_capacity(len.min(READ_STEP));
        while values.len() < len {
            let start = values.len();
            let step = (len - start).min(READ_STEP);
            values.reserve(step);
            let spare = values.spare_capacity_mut().as_mut_ptr().cast::<u8>();
            // SAFETY: The vector has spare capacity for `step` elements, and `u8` accepts every
            // bit pattern. Its length does not include them until the read succeeds.
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(spare, step * std::mem::size_of::<i64>()) };
            self.reader.read_bytes(bytes)?;
            // SAFETY: Every byte of these `step` elements was initialized by `read_bytes`, and
            // every bit pattern is a valid `i64`.
            unsafe { values.set_len(start + step) };
        }
        for value in &mut values {
            *value = value.to_be();
        }
        Ok(values)
    }
    fn get_f32(&mut self) -> Result<f32> {
        let mut buf = [0u8; 4];
        self.reader.read_bytes(&mut buf)?;
        Ok(f32::from_be_bytes(buf))
    }
    fn get_f64(&mut self) -> Result<f64> {
        let mut buf = [0u8; 8];
        self.reader.read_bytes(&mut buf)?;
        Ok(f64::from_be_bytes(buf))
    }

    fn get_string(&mut self) -> Result<Cow<'a, str>> {
        let len = self.get_string_len()? as usize;
        self.reader.read_string(len)
    }

    fn get_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        self.reader.read_byte_array(len)
    }
}

impl<'a, D: NbtDataSource<'a>> NbtReadHelperBedrock<D> {
    fn get_u8(&mut self) -> Result<u8> {
        self.reader.read_u8()
    }

    fn get_var_u32(&mut self) -> Result<u32> {
        read_var_u32(|| self.get_u8())
    }

    fn get_var_i32(&mut self) -> Result<i32> {
        Ok(decode_zigzag_i32(self.get_var_u32()?))
    }

    fn get_var_u64(&mut self) -> Result<u64> {
        read_var_u64(|| self.get_u8())
    }

    fn get_var_i64(&mut self) -> Result<i64> {
        Ok(decode_zigzag_i64(self.get_var_u64()?))
    }

    fn get_string_len(&mut self) -> Result<u32> {
        self.get_var_u32()
    }
}

impl<'a, D: NbtDataSource<'a>> NbtReadHelper<'a> for NbtReadHelperBedrock<D> {
    type Reader = D;

    fn reader(&mut self) -> &mut D {
        &mut self.reader
    }

    fn skip_string(&mut self) -> Result<()> {
        let len = self.get_string_len()? as i64;
        self.skip_bytes(len)
    }

    fn get_u8(&mut self) -> Result<u8> {
        self.reader.read_u8()
    }
    fn get_i8(&mut self) -> Result<i8> {
        Ok(self.reader.read_u8()? as i8)
    }
    fn get_i16(&mut self) -> Result<i16> {
        let mut buf = [0u8; 2];
        self.reader.read_bytes(&mut buf)?;
        Ok(i16::from_le_bytes(buf))
    }
    fn get_i32(&mut self) -> Result<i32> {
        self.get_var_i32()
    }
    fn get_i64(&mut self) -> Result<i64> {
        self.get_var_i64()
    }
    fn get_i32_array(&mut self, len: usize) -> Result<Vec<i32>> {
        self.reader.read_var_i32_array(len)
    }
    fn get_i64_array(&mut self, len: usize) -> Result<Vec<i64>> {
        self.reader.read_var_i64_array(len)
    }
    fn get_f32(&mut self) -> Result<f32> {
        let mut buf = [0u8; 4];
        self.reader.read_bytes(&mut buf)?;
        Ok(f32::from_le_bytes(buf))
    }
    fn get_f64(&mut self) -> Result<f64> {
        let mut buf = [0u8; 8];
        self.reader.read_bytes(&mut buf)?;
        Ok(f64::from_le_bytes(buf))
    }

    fn get_string(&mut self) -> Result<Cow<'a, str>> {
        let len = self.get_string_len()? as usize;
        self.reader.read_string(len)
    }

    fn get_byte_array(&mut self, len: usize) -> Result<Cow<'a, [i8]>> {
        self.reader.read_byte_array(len)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::serializer::{NbtWriteHelper, NbtWriteHelperBedrock};

    use super::{NbtReadHelper, NbtReadHelperBedrock, NbtReadHelperJava};

    /// `FloatTag.valueOf` and `DoubleTag.valueOf` return their `ZERO` for `-0.0`, so vanilla
    /// loads a signed zero as `0.0`.
    #[test]
    fn a_signed_zero_tag_loads_as_zero() {
        use crate::tag::NbtTag;
        let double = (-0.0f64).to_be_bytes();
        let mut reader = NbtReadHelperJava::new(Cursor::new(&double[..]));
        let tag = NbtTag::deserialize_data(&mut reader, 6).unwrap();
        assert!(matches!(tag, NbtTag::Double(value) if value.to_bits() == 0));
        let float = (-0.0f32).to_be_bytes();
        let mut reader = NbtReadHelperJava::new(Cursor::new(&float[..]));
        let tag = NbtTag::deserialize_data(&mut reader, 5).unwrap();
        assert!(matches!(tag, NbtTag::Float(value) if value.to_bits() == 0));
    }

    #[test]
    fn java_numeric_arrays_decode_big_endian_values() {
        let ints = [i32::MIN, -1, 0, 1, i32::MAX];
        let int_bytes: Vec<u8> = ints.iter().flat_map(|value| value.to_be_bytes()).collect();
        let mut reader = NbtReadHelperJava::new(Cursor::new(int_bytes.as_slice()));
        assert_eq!(reader.get_i32_array(ints.len()).unwrap(), ints);

        let longs = [i64::MIN, -1, 0, 1, i64::MAX];
        let long_bytes: Vec<u8> = longs.iter().flat_map(|value| value.to_be_bytes()).collect();
        let mut reader = NbtReadHelperJava::new(Cursor::new(long_bytes.as_slice()));
        assert_eq!(reader.get_i64_array(longs.len()).unwrap(), longs);
    }

    #[test]
    fn bedrock_numeric_arrays_decode_zigzag_varints() {
        let ints = [i32::MIN, -1, 0, 1, i32::MAX];
        let longs = [i64::MIN, -1, 0, 1, i64::MAX];
        let mut bytes = Vec::new();
        let mut writer = NbtWriteHelperBedrock::new(&mut bytes);
        for value in ints {
            writer.write_i32(value).unwrap();
        }
        for value in longs {
            writer.write_i64(value).unwrap();
        }
        writer.write_u8(123).unwrap();

        let mut reader = NbtReadHelperBedrock::new(Cursor::new(bytes.as_slice()));
        assert_eq!(reader.get_i32_array(ints.len()).unwrap(), ints);
        assert_eq!(reader.get_i64_array(longs.len()).unwrap(), longs);
        assert_eq!(reader.get_u8().unwrap(), 123);
    }

    /// The writer has no element limit, so a file reader has none, or the server refuses what it
    /// saved. The limit of the other readers stays.
    #[test]
    fn a_file_reads_what_the_writer_writes() {
        use crate::{Error, MAX_ARRAY_LENGTH, Nbt, deserializer::NbtStreamReader, tag::NbtTag};
        const LEN: usize = 2 * MAX_ARRAY_LENGTH + 3;
        let tags = [
            NbtTag::ByteArray((0..LEN).map(|i| i as i8).collect()),
            NbtTag::IntArray((0..LEN as i32).collect()),
            NbtTag::LongArray((0..LEN as i64).map(|i| i << 33).collect()),
            NbtTag::List((0..LEN).map(|i| NbtTag::Byte(i as i8)).collect()),
        ];
        for tag in tags {
            let mut root = crate::compound::NbtCompound::new();
            root.put("large", tag);
            root.put_int("after", 7);
            let document = Nbt::new(String::new(), root);
            let bytes = document.clone().write().unwrap();
            let read = [
                Nbt::read(&mut NbtReadHelperJava::from_file(Cursor::new(&bytes[..]))),
                Nbt::read(&mut NbtReadHelperJava::from_file(Cursor::new(
                    bytes.to_vec(),
                ))),
                Nbt::read(&mut NbtReadHelperJava::from_file(NbtStreamReader(
                    Cursor::new(&bytes[..]),
                ))),
            ];
            for read in read {
                assert!(read.unwrap() == document, "the document changed");
            }
            assert!(matches!(
                Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(&bytes[..]))),
                Err(Error::LargeLength(LEN))
            ));
        }
    }

    /// A broken length in a file ends at the end of the data. The reader reserves at most one step
    /// more than the data that is there.
    #[test]
    fn a_broken_length_in_a_file_costs_no_memory() {
        use crate::{Error, deserializer::NbtStreamReader, tag::NbtTag};
        for tag_id in [7u8, 9, 11, 12] {
            let mut bytes = Vec::new();
            if tag_id == 9 {
                bytes.push(3);
            }
            bytes.extend(i32::MAX.to_be_bytes());
            bytes.extend([1; 64]);
            let mut direct = NbtReadHelperJava::from_file(Cursor::new(&bytes[..]));
            let mut stream = NbtReadHelperJava::from_file(NbtStreamReader(Cursor::new(&bytes[..])));
            for read in [
                NbtTag::deserialize_data(&mut direct, tag_id),
                NbtTag::deserialize_data(&mut stream, tag_id),
            ] {
                assert!(matches!(read, Err(Error::Incomplete(_))), "{tag_id}");
            }
        }
    }
}
