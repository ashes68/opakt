//! 纯 Rust 流式多帧 Zstandard 读写器（基于 `structured-zstd = "=0.5.0"`，与 pakt-engine 同版本）。
//! 设计要点（安全优先）：
//! - 零 FFI / 零 C 编译工具链（`build = false`）。
//! - 写侧：每攒满 256 KiB 输入压成一个标准独立 zstd 帧，强制 `set_content_checksum(true)`（XXH64）与内容大小头。
//! - 读侧：强制单帧窗口上限 `MAX_WINDOW_BYTES = 128 MiB`、强制 `ContentChecksum::Verify`；
//!   已消费输入定期 compact 保证内存与文件总大小无关；严格拒绝未知魔数/尾随垃圾/残缺帧；
//!   配合上层 TAR 结束后的 `drain_to_eof` 排空，保证每一帧尾部 XXH64 与尾部完整性都被校验。

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use structured_zstd::decoding::{find_frame_compressed_size, ContentChecksum, FrameDecoder};
use structured_zstd::encoding::{CompressionLevel, FrameCompressor};

pub const MAX_WINDOW_BYTES: u64 = 128 * 1024 * 1024;
const WRITE_CHUNK_INPUT: usize = 256 * 1024;
const READ_INPUT_REFILL: usize = 256 * 1024;
const READ_OUTPUT_BLOCK: usize = 128 * 1024;

fn map_dec_err(e: structured_zstd::decoding::errors::FrameDecoderError) -> io::Error {
    let msg = format!("{e:?}");
    let kind =
        if msg.contains("WindowSizeTooBig") || msg.contains("Window") && msg.contains("Limit") {
            io::ErrorKind::OutOfMemory
        } else {
            io::ErrorKind::InvalidData
        };
    io::Error::new(kind, format!("zstd 解码或帧校验失败: {msg}"))
}

fn make_decoder() -> io::Result<FrameDecoder> {
    let mut d = FrameDecoder::new();
    d.set_max_window_size(MAX_WINDOW_BYTES).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("zstd 窗口上限参数非法: {e:?}"),
        )
    })?;
    d.set_content_checksum(ContentChecksum::Verify);
    Ok(d)
}

pub struct ZstdFrameWriter<W: Write> {
    inner: Option<W>,
    comp: FrameCompressor,
    buf: Vec<u8>,
    total_in: u64,
    finished: bool,
}

impl<W: Write> ZstdFrameWriter<W> {
    pub fn new(inner: W, level: i32) -> Self {
        let mut comp = FrameCompressor::new(CompressionLevel::Level(level));
        comp.set_content_checksum(true);
        comp.set_content_size_flag(true);
        Self {
            inner: Some(inner),
            comp,
            buf: Vec::with_capacity(WRITE_CHUNK_INPUT),
            total_in: 0,
            finished: false,
        }
    }

    fn flush_frame(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let out = self.comp.compress_independent_frame(&self.buf);
        self.inner
            .as_mut()
            .expect("writer inner already taken")
            .write_all(&out)?;
        self.buf.clear();
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        if !self.finished {
            self.flush_frame()?;
            if self.total_in == 0 {
                // 空输入也输出一个合法空帧，保证文件始终符合 Zstandard 规范
                let empty = self.comp.compress_independent_frame(&[]);
                self.inner.as_mut().unwrap().write_all(&empty)?;
            }
            self.inner.as_mut().unwrap().flush()?;
            self.finished = true;
        }
        Ok(self.inner.take().expect("inner present"))
    }
}

impl<W: Write> Write for ZstdFrameWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.finished {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "writer already finished",
            ));
        }
        self.buf.extend_from_slice(data);
        self.total_in += data.len() as u64;
        if self.buf.len() >= WRITE_CHUNK_INPUT {
            self.flush_frame()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // 不在每次 write 时切碎压缩帧；仅由上层 finish() 写出剩余帧与尾部
        self.inner.as_mut().unwrap().flush()
    }
}

pub struct ZstdFrameReader<R: Read> {
    inner: R,
    dec: FrameDecoder,
    in_buf: Vec<u8>,
    in_pos: usize,
    eof_reached: bool,
    chunk: [u8; READ_OUTPUT_BLOCK],
    chunk_pos: usize,
    chunk_len: usize,
    in_frame: bool,
}

impl<R: Read> ZstdFrameReader<R> {
    pub fn new(inner: R) -> io::Result<Self> {
        Ok(Self {
            inner,
            dec: make_decoder()?,
            in_buf: Vec::with_capacity(READ_INPUT_REFILL + 64),
            in_pos: 0,
            eof_reached: false,
            chunk: [0u8; READ_OUTPUT_BLOCK],
            chunk_pos: 0,
            chunk_len: 0,
            in_frame: false,
        })
    }

    fn compact(&mut self) {
        if self.in_pos > 0 {
            self.in_buf.drain(..self.in_pos);
            self.in_pos = 0;
        }
    }

    fn read_more_input(&mut self, target_avail: usize) -> io::Result<()> {
        self.compact();
        let mut tmp = [0u8; READ_INPUT_REFILL];
        while self.in_buf.len() < target_avail && !self.eof_reached {
            let n = self.inner.read(&mut tmp)?;
            if n == 0 {
                self.eof_reached = true;
            } else {
                self.in_buf.extend_from_slice(&tmp[..n]);
            }
        }
        Ok(())
    }

    fn next_chunk(&mut self) -> io::Result<bool> {
        loop {
            if self.in_frame && self.dec.is_finished() && self.dec.can_collect() == 0 {
                self.compact();
                self.in_frame = false;
            }

            if !self.in_frame {
                self.read_more_input(8)?;
                if self.in_buf.is_empty() {
                    // 干净 EOF（仅在所有帧均已完整结束且 XXH64 已验证时到达）
                    return Ok(false);
                }
                if self.in_buf.len() < 4 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "zstd 流尾残留不足 4 字节的残缺数据（非干净 EOF）",
                    ));
                }
                let b = &self.in_buf[..4];
                if b == [0x28, 0xB5, 0x2F, 0xFD] {
                    self.dec = make_decoder()?;
                    self.in_pos = 0;
                    self.in_frame = true;
                } else if (b[0] & 0xF0) == 0x50 && b[1] == 0x2A && b[2] == 0x4D && b[3] == 0x18 {
                    // Skippable frame：按 RFC 8878 跳过其声明长度，但同样严格检查截断
                    self.read_more_input(8)?;
                    if self.in_buf.len() < 8 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "skippable zstd 帧头截断",
                        ));
                    }
                    let skip_len = u32::from_le_bytes([
                        self.in_buf[4],
                        self.in_buf[5],
                        self.in_buf[6],
                        self.in_buf[7],
                    ]) as usize;
                    let total = 8usize.checked_add(skip_len).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "skippable 帧长度溢出")
                    })?;
                    // 分块读取丢弃 payload，绝不一次性把 skip_len 全部读入内存
                    self.in_pos = 8;
                    let mut remaining = skip_len;
                    while remaining > 0 {
                        self.read_more_input(READ_INPUT_REFILL)?;
                        let avail = self.in_buf.len() - self.in_pos;
                        if avail == 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "skippable 帧 payload 截断",
                            ));
                        }
                        let take = remaining.min(avail);
                        self.in_pos += take;
                        remaining -= take;
                    }
                    self.compact();
                    let _ = total;
                    continue;
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "zstd 流出现未知魔数 {:02x?}（尾随垃圾或未预期拼接格式，严格拒绝）",
                            b
                        ),
                    ));
                }
            }

            // 当前正处于一个 Zstd 帧内
            self.read_more_input(READ_INPUT_REFILL)?;
            if self.in_pos == self.in_buf.len() {
                // 输入缓冲已空
                if self.dec.is_finished() && self.dec.can_collect() == 0 {
                    continue;
                }
                if self.eof_reached {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "zstd 帧数据在 EOF 前未完成（截断）",
                    ));
                }
                continue;
            }

            let (read, written) = self
                .dec
                .decode_from_to(&self.in_buf[self.in_pos..], &mut self.chunk)
                .map_err(map_dec_err)?;
            self.in_pos += read;
            if self.in_pos >= READ_INPUT_REFILL {
                self.compact();
            }
            if written > 0 {
                self.chunk_len = written;
                self.chunk_pos = 0;
                return Ok(true);
            }
            if read == 0 {
                if self.dec.is_finished() && self.dec.can_collect() == 0 {
                    continue;
                }
                if self.in_pos < self.in_buf.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd 解码器对非空输入返回零进展（疑似损坏块头）",
                    ));
                }
                if self.eof_reached {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "zstd 帧未完成即遇 EOF",
                    ));
                }
            }
        }
    }
}

impl<R: Read> Read for ZstdFrameReader<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        while self.chunk_pos >= self.chunk_len {
            if !self.next_chunk()? {
                return Ok(0);
            }
        }
        let n = (self.chunk_len - self.chunk_pos).min(dst.len());
        dst[..n].copy_from_slice(&self.chunk[self.chunk_pos..self.chunk_pos + n]);
        self.chunk_pos += n;
        Ok(n)
    }
}

/// 暴露帧边界工具以便测试或诊断使用（避免 dead_code）
pub fn first_frame_size(buf: &[u8]) -> usize {
    find_frame_compressed_size(buf).unwrap_or(buf.len())
}

/// 队列适配器（供需要 VecDeque 语义的调用方备用）
pub struct ChunkQueue {
    pub q: VecDeque<u8>,
}
