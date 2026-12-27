// Created by NMKato Solutions
// Flush Windows marker data and NTFS metadata on the write itself. The
// normal File::open cannot open a directory for a Unix-style fsync on Windows.
pub(super) fn write_through(options: &mut std::fs::OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
    options.custom_flags(FILE_FLAG_WRITE_THROUGH);
}
