//! One output stream of a command on disk: the start in one file, the end in a ring of the same
//! size, and a small file that says which bytes these are.
//!
//! The supervisor writes while helpers read, without a lock between them. Bytes are given up in
//! the index before they are overwritten, and announced in it after they are written, so a reader
//! that looks at the index before and after reading never returns wrong bytes.

use ora_remote_protocol::{Bytes, OutputChunk, OutputFrom};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Which stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Name {
    Stdout,
    Stderr,
}

impl Name {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// The three files of a stream.
struct Files {
    index: PathBuf,
    head: PathBuf,
    tail: PathBuf,
}

impl Files {
    fn of(base: &Path) -> Self {
        Self {
            index: base.with_extension("index"),
            head: base.with_extension("head"),
            tail: base.with_extension("tail"),
        }
    }
}

/// Positions in everything the command printed. Kept are the bytes before `head`, and those from
/// `tail` to `end`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Index {
    head: u64,
    tail: u64,
    end: u64,
    /// Bytes per side; fixed when the stream is created.
    side: u64,
}

impl Index {
    const LENGTH: usize = 48;

    /// Writes the positions between two copies of a counter, so that a reader notices a write
    /// that happened while it read.
    fn store(self, file: &File, revision: u64) -> io::Result<()> {
        let fields = [
            revision, self.head, self.tail, self.end, self.side, revision,
        ];
        let mut bytes = [0; Self::LENGTH];
        for (target, field) in bytes.chunks_exact_mut(8).zip(fields) {
            target.copy_from_slice(&field.to_le_bytes());
        }
        file.write_all_at(&bytes, 0)
    }

    fn load(file: &File) -> io::Result<Self> {
        for _ in 0..1000 {
            let mut bytes = [0; Self::LENGTH];
            file.read_exact_at(&mut bytes, 0)?;
            let mut fields = [0; 6];
            for (field, source) in fields.iter_mut().zip(bytes.chunks_exact(8)) {
                *field = u64::from_le_bytes(source.try_into().map_err(io::Error::other)?);
            }
            let [before, head, tail, end, side, after] = fields;
            if before == after && side > 0 && head <= end && tail <= end {
                return Ok(Self {
                    head,
                    tail,
                    end,
                    side,
                });
            }
            std::thread::yield_now();
        }
        Err(io::Error::new(
            ErrorKind::InvalidData,
            "the output index is damaged",
        ))
    }
}

/// Keeps what a command prints within the limit.
pub struct Writer {
    index_file: File,
    head: File,
    tail: File,
    index: Index,
    revision: u64,
    /// The start is complete, or writing it failed; from then on everything goes to the ring.
    head_closed: bool,
}

impl Writer {
    /// Creates the files. The index has its final size at once, so that counting goes on when
    /// the disk is full.
    pub fn create(base: &Path, side: u64) -> io::Result<Self> {
        let files = Files::of(base);
        let open = |path: &Path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
        };
        let writer = Self {
            index_file: open(&files.index)?,
            head: open(&files.head)?,
            tail: open(&files.tail)?,
            index: Index {
                side: side.max(1),
                ..Index::default()
            },
            revision: 0,
            head_closed: false,
        };
        writer.index.store(&writer.index_file, writer.revision)?;
        Ok(writer)
    }

    /// Takes the next bytes of the stream. What cannot be written is counted as lost; the command
    /// is never held up or ended because of it.
    pub fn push(&mut self, mut data: &[u8]) {
        if !self.head_closed {
            let room = (self.index.side - self.index.head) as usize;
            let (start, rest) = data.split_at(data.len().min(room));
            if self.head.write_all_at(start, self.index.head).is_ok() {
                self.index.head += start.len() as u64;
                self.index.end += start.len() as u64;
                self.index.tail = self.index.end;
                data = rest;
                self.head_closed = self.index.head == self.index.side;
            } else {
                self.head_closed = true;
            }
        }
        for piece in data.chunks(self.index.side as usize) {
            let end = self.index.end + piece.len() as u64;
            self.index.tail = self.index.tail.max(end.saturating_sub(self.index.side));
            self.publish();
            if self.write_ring(piece).is_err() {
                self.index.tail = end;
            }
            self.index.end = end;
        }
        self.publish();
    }

    /// Writes one piece at the place its position has in the ring.
    fn write_ring(&self, piece: &[u8]) -> io::Result<()> {
        let place = self.index.end % self.index.side;
        let (first, second) = piece.split_at(piece.len().min((self.index.side - place) as usize));
        self.tail.write_all_at(first, place)?;
        self.tail.write_all_at(second, 0)
    }

    fn publish(&mut self) {
        self.revision += 1;
        // Overwriting existing bytes needs no space. If it fails all the same, readers see less
        // output than there was, but never wrong output.
        let _ = self.index.store(&self.index_file, self.revision);
    }
}

/// Reads part of a stream, crossing from the start to the end where nothing is missing between
/// them. A stream that was never created is empty.
pub fn read(base: &Path, from: OutputFrom, max_bytes: u32) -> io::Result<OutputChunk> {
    let files = Files::of(base);
    let index_file = match File::open(&files.index) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(OutputChunk::Kept {
                start: 0,
                data: Bytes::default(),
                lost: 0,
                next: 0,
                total: 0,
            });
        }
        Err(error) => return Err(error),
    };
    let index = Index::load(&index_file)?;
    let max_bytes = u64::from(max_bytes);
    let requested = match from {
        OutputFrom::Offset(offset) => offset.min(index.end),
        OutputFrom::End => index.end.saturating_sub(max_bytes),
    };
    let mut start = requested;
    let mut data = Vec::new();
    if start < index.head {
        let end = index.head.min(start + max_bytes);
        data = read_range(&File::open(&files.head)?, start..end)?;
    } else {
        start = start.max(index.tail);
    }
    let from_ring = (start + data.len() as u64)..index.end.min(start + max_bytes);
    if !from_ring.is_empty() && from_ring.start >= index.tail {
        let tail = File::open(&files.tail)?;
        let mut ring = Vec::new();
        let mut position = from_ring.start;
        while position < from_ring.end {
            let place = position % index.side;
            let length = (from_ring.end - position).min(index.side - place);
            ring.extend(read_range(&tail, place..place + length)?);
            position += length;
        }
        // Bytes given up since the index was read may have been overwritten meanwhile.
        let kept_from = Index::load(&index_file)?.tail;
        let overwritten = kept_from
            .saturating_sub(from_ring.start)
            .min(ring.len() as u64);
        if overwritten > 0 && data.is_empty() {
            ring.drain(..overwritten as usize);
            start += overwritten;
            data = ring;
        } else if overwritten == 0 {
            data.extend(ring);
        }
    }
    Ok(OutputChunk::Kept {
        start,
        lost: start - requested,
        next: start + data.len() as u64,
        total: index.end,
        data: Bytes(data),
    })
}

fn read_range(file: &File, range: Range<u64>) -> io::Result<Vec<u8>> {
    let mut data = vec![0; (range.end - range.start) as usize];
    file.read_exact_at(&mut data, range.start)?;
    Ok(data)
}

#[cfg(test)]
mod tests;
