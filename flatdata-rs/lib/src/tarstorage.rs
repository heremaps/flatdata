use crate::storage::{ResourceStorage, StorageHandle, Stream};

use memmap2::Mmap;
use std::{
    collections::HashMap,
    convert::TryFrom,
    fs::File,
    io,
    ops::Range,
    path::{Path, PathBuf},
    slice,
    sync::Arc,
};

/// Internal storage of file entries in tar archive.
#[derive(Debug)]
struct MemoryMappedTarArchiveStorage {
    archive_map: Mmap,
    file_ranges: HashMap<PathBuf, Range<usize>>,
}

impl MemoryMappedTarArchiveStorage {
    pub fn new(tar_path: &Path) -> Result<Self, io::Error> {
        let file = File::open(tar_path)?;
        let archive_map = unsafe { Mmap::map(&file)? };
        let mut archive = tar::Archive::new(std::io::Cursor::new(&archive_map[..]));

        let file_ranges = archive
            .entries_with_seek()?
            .map(|entry| {
                let entry = entry?;
                let path = entry.path()?;
                let path = if let Ok(stripped_path) = path.strip_prefix(".") {
                    stripped_path.to_path_buf()
                } else {
                    path.to_path_buf()
                };
                let offset = usize::try_from(entry.raw_file_position()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Tar entry offset too large")
                })?;
                let size = usize::try_from(entry.size()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Tar entry size too large")
                })?;
                if entry.header().entry_size()? != entry.size() {
                    // We can only memory-map contiguous files
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Sparse files are not supported",
                    ));
                }

                let end = offset
                    .checked_add(size)
                    .filter(|&end| end <= archive_map.len())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "Tar entry out of bounds")
                    })?;
                Ok((path, offset..end))
            })
            .collect::<Result<HashMap<PathBuf, Range<usize>>, io::Error>>()?;

        Ok(Self {
            archive_map,
            file_ranges,
        })
    }

    pub fn read(&self, path: &Path) -> Option<&[u8]> {
        self.file_ranges.get(path).map(|range| {
            // We cannot prove to Rust that the buffer will live as long as the storage
            // (we never delete mappings), so we need to manually extend lifetime
            let extended_lifetime_archive_map =
                unsafe { slice::from_raw_parts(self.archive_map.as_ptr(), self.archive_map.len()) };

            &extended_lifetime_archive_map[range.clone()]
        })
    }
}

/// Read-only resource storage on disk using a memory mapped tar archive.
///
/// Used to read flatdata archives from a tar archive on disk.
///
/// # Examples
///
/// ```rust,no_run
/// use flatdata::{TarArchiveResourceStorage, Vector};
/// use flatdata::test::X;
///
/// let storage = TarArchiveResourceStorage::new("/root/to/my/archive.tar")
///     .expect("failed to read tar archive");
/// let archive = X::open(storage).expect("failed to open");
/// // read data
/// archive.data();
/// ```
#[derive(Debug)]
pub struct TarArchiveResourceStorage {
    storage: Arc<MemoryMappedTarArchiveStorage>,
    sub_path: PathBuf,
}

impl TarArchiveResourceStorage {
    /// Create a memory mapped tar archive resource storage for a tar archive at a given path.
    pub fn new<P: Into<PathBuf>>(tar_path: P) -> Result<Arc<Self>, io::Error> {
        Ok(Arc::new(Self {
            storage: Arc::new(MemoryMappedTarArchiveStorage::new(&tar_path.into())?),
            sub_path: PathBuf::new(),
        }))
    }
}

impl ResourceStorage for TarArchiveResourceStorage {
    fn subdir(&self, dir: &str) -> StorageHandle {
        Arc::new(Self {
            storage: self.storage.clone(),
            sub_path: self.sub_path.join(dir),
        })
    }

    fn exists(&self, resource_name: &str) -> bool {
        self.storage
            .read(&self.sub_path.join(resource_name))
            .is_some()
    }

    fn remove(&self, _resource_name: &str) -> Result<(), io::Error> {
        Err(io::Error::other(
            "Removing parts of tar archives is not supported",
        ))
    }

    fn read_resource(&self, resource_name: &str) -> Result<&[u8], io::Error> {
        let resource_path = self.sub_path.join(resource_name);
        if let Some(data) = self.storage.read(&resource_path) {
            Ok(data)
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                String::from(resource_path.to_str().unwrap_or(resource_name)),
            ))
        }
    }

    fn create_output_stream(&self, _resource_name: &str) -> Result<Box<dyn Stream>, io::Error> {
        Err(io::Error::new(
            io::ErrorKind::Other,
            "Writing to tar archives is not supported",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BLOCK_SIZE: usize = 512;

    // Offsets of the header fields used by the tests (POSIX 1003.1-1990 / GNU tar)
    const SIZE_OFFSET: usize = 124;
    const SIZE_LENGTH: usize = 12;
    const CHKSUM_OFFSET: usize = 148;
    const CHKSUM_LENGTH: usize = 8;
    const TYPEFLAG_OFFSET: usize = 156;
    const MAGIC_OFFSET: usize = 257;

    const SCHEMA_NAME: &str = "empty.schema";
    const SCHEMA_CONTENT: &str = "namespace n{\narchive A {\n}\n}";
    const LONG_NAME: &str = "Lorem-ipsum-dolor-sit-amet-consectetur-adipiscing-elit-sed-do-\
                             eiusmod-tempor-incididunt-ut-labore-et-dolore-magna-aliqua";
    const LONG_NAME_CONTENT: &str = "hello";
    const LARGE_SIZE: u64 = 20 * 1024 * 1024 * 1024;

    #[derive(Clone, Copy)]
    enum SizeEncoding {
        Octal,
        Base256,
    }

    fn encode_size(header: &mut [u8], size: u64, encoding: SizeEncoding) {
        let field = &mut header[SIZE_OFFSET..SIZE_OFFSET + SIZE_LENGTH];
        match encoding {
            SizeEncoding::Octal => {
                field[..SIZE_LENGTH - 1].copy_from_slice(format!("{:011o}", size).as_bytes());
            }
            SizeEncoding::Base256 => {
                // GNU base-256: highest bit of the first byte set, big-endian value in the
                // remaining bytes
                field[0] = 0x80;
                field[SIZE_LENGTH - 8..].copy_from_slice(&size.to_be_bytes());
            }
        }
    }

    fn make_header(name: &str, size: u64, typeflag: u8, encoding: SizeEncoding) -> Vec<u8> {
        let mut header = vec![0u8; BLOCK_SIZE];
        let name_len = name.len().min(100);
        header[..name_len].copy_from_slice(&name.as_bytes()[..name_len]);
        header[100..107].copy_from_slice(b"0000644"); // mode
        encode_size(&mut header, size, encoding);
        header[TYPEFLAG_OFFSET] = typeflag;
        header[MAGIC_OFFSET..MAGIC_OFFSET + 8].copy_from_slice(b"ustar  \0"); // GNU magic + version

        // Checksum is computed with the checksum field filled with spaces
        header[CHKSUM_OFFSET..CHKSUM_OFFSET + CHKSUM_LENGTH].fill(b' ');
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        header[CHKSUM_OFFSET..CHKSUM_OFFSET + 7]
            .copy_from_slice(format!("{:06o}\0", sum).as_bytes());
        header
    }

    fn file_header(name: &str, size: u64) -> Vec<u8> {
        make_header(name, size, b'0', SizeEncoding::Octal)
    }

    fn pad_to_block(data: &[u8]) -> Vec<u8> {
        let mut data = data.to_vec();
        data.resize(data.len().div_ceil(BLOCK_SIZE) * BLOCK_SIZE, 0);
        data
    }

    fn end_of_archive() -> Vec<u8> {
        vec![0u8; 2 * BLOCK_SIZE]
    }

    /// Valid archive with:
    /// * a regular file with an octal encoded size
    /// * a file with a long (>100 characters) name and a base-256 encoded size
    fn create_test_tar_content() -> Vec<u8> {
        [
            file_header(SCHEMA_NAME, SCHEMA_CONTENT.len() as u64), // offset 0
            pad_to_block(SCHEMA_CONTENT.as_bytes()),               // offset 512
            make_header(
                "././@LongLink",
                LONG_NAME.len() as u64 + 1,
                b'L',
                SizeEncoding::Octal,
            ), // offset 1024
            pad_to_block(LONG_NAME.as_bytes()),                    // offset 1536
            make_header(
                &LONG_NAME[..100],
                LONG_NAME_CONTENT.len() as u64,
                b'0',
                SizeEncoding::Base256,
            ), // offset 2048
            pad_to_block(LONG_NAME_CONTENT.as_bytes()),            // offset 2560
            end_of_archive(),
        ]
        .concat()
    }

    /// Temporary file removed on drop
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(content: &[u8]) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "flatdata-tarstorage-test-{}-{}.tar",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, content).expect("failed to write temporary tar file");
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn open(content: &[u8]) -> Result<MemoryMappedTarArchiveStorage, io::Error> {
        let file = TempFile::new(content);
        MemoryMappedTarArchiveStorage::new(&file.0)
    }

    fn assert_invalid_data(result: Result<MemoryMappedTarArchiveStorage, io::Error>) {
        match result {
            Ok(storage) => panic!("expected an error, got {:?}", storage.file_ranges),
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}"),
        }
    }

    #[test]
    fn read_tar_file_entries() {
        let storage = open(&create_test_tar_content()).expect("failed to open tar archive");

        assert_eq!(storage.file_ranges.len(), 2);
        // Regular filename and octal filesize encoding
        assert_eq!(
            storage.file_ranges[Path::new(SCHEMA_NAME)],
            512..512 + SCHEMA_CONTENT.len()
        );
        // Long (>100 characters) filenames and base-256 filesize encoding
        assert_eq!(
            storage.file_ranges[Path::new(LONG_NAME)],
            2560..2560 + LONG_NAME_CONTENT.len()
        );
        assert_eq!(
            storage.read(Path::new(LONG_NAME)),
            Some(LONG_NAME_CONTENT.as_bytes())
        );
    }

    #[test]
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    fn read_tar_file_entries_with_large_file_sizes() {
        // A sparse file, so the 20 GiB of file data take no disk space
        let file = TempFile::new(&make_header(
            "large.bin",
            LARGE_SIZE,
            b'0',
            SizeEncoding::Base256,
        ));
        File::options()
            .write(true)
            .open(&file.0)
            .and_then(|f| f.set_len(BLOCK_SIZE as u64 + LARGE_SIZE))
            .expect("failed to extend temporary tar file");

        let storage = MemoryMappedTarArchiveStorage::new(&file.0).expect("failed to open");

        assert_eq!(storage.file_ranges.len(), 1);
        assert_eq!(
            storage.file_ranges[Path::new("large.bin")],
            512..512 + LARGE_SIZE as usize
        );
    }

    #[test]
    fn reject_entry_slightly_larger_than_remaining_data() {
        let content = [
            file_header("file", 2 * BLOCK_SIZE as u64 + 1),
            vec![b'x'; 2 * BLOCK_SIZE],
        ]
        .concat();
        assert_invalid_data(open(&content));
    }

    #[test]
    fn reject_huge_base256_size_in_truncated_archive() {
        let content = make_header("file", LARGE_SIZE, b'0', SizeEncoding::Base256);
        assert_invalid_data(open(&content));
    }

    #[test]
    fn reject_long_name_exceeding_archive() {
        let content = [
            make_header(
                "././@LongLink",
                4 * BLOCK_SIZE as u64,
                b'L',
                SizeEncoding::Octal,
            ),
            pad_to_block(LONG_NAME.as_bytes()),
        ]
        .concat();
        // Rejected by the tar crate itself, which fails to read the long name
        assert!(open(&content).is_err());
    }

    #[test]
    fn accept_entry_ending_exactly_at_end_of_archive() {
        let content = [
            file_header("file", 2 * BLOCK_SIZE as u64),
            vec![b'x'; 2 * BLOCK_SIZE],
        ]
        .concat();
        let storage = open(&content).expect("failed to open tar archive");

        assert_eq!(storage.file_ranges.len(), 1);
        assert_eq!(
            storage.file_ranges[Path::new("file")],
            512..512 + 2 * BLOCK_SIZE
        );
    }

    #[test]
    fn read_file_from_tar_resource_storage() {
        let file = TempFile::new(&create_test_tar_content());
        let storage = TarArchiveResourceStorage::new(&file.0).expect("failed to open");

        assert!(storage.exists(SCHEMA_NAME));
        assert_eq!(
            storage.read_resource(SCHEMA_NAME).expect("failed to read"),
            SCHEMA_CONTENT.as_bytes()
        );
    }

    #[test]
    fn fail_to_open_truncated_tar_resource_storage() {
        let file = TempFile::new(&make_header(
            "file",
            LARGE_SIZE,
            b'0',
            SizeEncoding::Base256,
        ));
        assert!(TarArchiveResourceStorage::new(&file.0).is_err());
    }
}
