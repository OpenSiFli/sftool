use crate::common::debug_sequence::DebugSequenceReplacementInfo;
use crate::common::ram_command::{Command, RamCommand, Response};
use crate::common::serial_io::for_tool;
use crate::progress::{ProgressOperation, ProgressStatus};
use crate::utils::Utils;
use crate::{CancelToken, Error, Result, SifliToolTrait, WriteFlashFile};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};

// A little-endian CRC-32 appended to its own payload gives a fixed residue.
// Locate it before uniform padding, including when the CRC itself ends in the
// padding byte. Keep only the digest at the start of the final run.
fn padded_image_len(mut file: &File, len: u32, pad: u8, cancel: &CancelToken) -> Result<u32> {
    const CRC: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);
    const RESIDUE: u32 = crc::CRC_32_ISO_HDLC.residue ^ crc::CRC_32_ISO_HDLC.xorout;
    file.rewind()?;
    let mut digest = CRC.digest();
    let mut prefix = digest.clone();
    let mut prefix_len = 0;
    let mut offset = 0;
    let mut buffer = [0; 8192];
    while offset < len {
        cancel.check_cancelled()?;
        let n = buffer.len().min((len - offset) as usize);
        let chunk = &mut buffer[..n];
        file.read_exact(chunk)?;
        if let Some(last) = chunk.iter().rposition(|&byte| byte != pad) {
            digest.update(&chunk[..=last]);
            prefix = digest.clone();
            prefix_len = offset + last as u32 + 1;
            digest.update(&chunk[last + 1..]);
        } else {
            digest.update(chunk);
        }
        offset += n as u32;
    }

    for end in prefix_len..len {
        if end % 8192 == 0 {
            cancel.check_cancelled()?;
        }
        if end >= 4 && prefix.clone().finalize() == RESIDUE {
            return Ok(end);
        }
        prefix.update(&[pad]);
    }
    Ok(len)
}

fn trailer_check(mut file: &File, address: u32, len: u32, cancel: &CancelToken) -> Result<Command> {
    let mut trailer = [0; 4];
    file.seek(SeekFrom::Start(u64::from(len - 4)))?;
    file.read_exact(&mut trailer)?;
    let mut offset = len - 4;
    if matches!(trailer[3], 0 | 0xff) {
        offset = padded_image_len(file, len, trailer[3], cancel)? - 4;
        file.seek(SeekFrom::Start(u64::from(offset)))?;
        file.read_exact(&mut trailer)?;
    }
    file.rewind()?;
    Ok(Command::Verify {
        address: address
            .checked_add(offset)
            .ok_or_else(|| Error::invalid_input("flash address overflow"))?,
        len: 4,
        crc: Utils::calculate_crc32(&trailer),
    })
}

struct FlashCheck<'a> {
    address: u32,
    len: u32,
    crc: u32,
    source: Option<&'a File>,
    trailer: Option<Command>,
}

impl<'a> FlashCheck<'a> {
    fn for_file(file: &'a WriteFlashFile) -> Result<Self> {
        let len = u32::try_from(file.file.metadata()?.len())
            .map_err(|_| Error::invalid_input("file too large for flash command"))?;
        Ok(Self {
            address: file.address,
            len,
            crc: file.crc32,
            source: Some(&file.file),
            trailer: None,
        })
    }

    fn matches<T: SifliToolTrait + RamCommand>(&mut self, tool: &mut T) -> Result<bool> {
        tool.check_cancelled()?;
        let whole = Command::Verify {
            address: self.address,
            len: self.len,
            crc: self.crc,
        };
        if tool.command(whole)? != Response::Ok {
            return Ok(false);
        }
        // Equal-length images carrying their own CRC can have the same whole-file
        // CRC. Reuse the trailer check if a mismatch leads to a verified write.
        let Some(file) = self.source.filter(|_| self.len > 4) else {
            return Ok(true);
        };
        let check = match &self.trailer {
            Some(command) => command,
            None => self.trailer.insert(trailer_check(
                file,
                self.address,
                self.len,
                &tool.base().cancel_token,
            )?),
        };
        tool.check_cancelled()?;
        Ok(tool.command(check.clone())? == Response::Ok)
    }

    fn verify<T: SifliToolTrait + RamCommand>(&mut self, tool: &mut T) -> Result<()> {
        let address = self.address;
        let len = self.len;
        let spinner = tool
            .progress()
            .create_spinner(ProgressOperation::Verify { address, len });
        if !self.matches(tool)? {
            return Err(Error::protocol(format!(
                "verify failed for 0x{:08X}..0x{:08X}",
                address,
                address.saturating_add(len.saturating_sub(1))
            )));
        }
        spinner.finish(ProgressStatus::Success);
        Ok(())
    }
}

/// 通用的Flash写入操作实现
pub struct FlashWriter;

impl FlashWriter {
    /// 擦除所有Flash区域
    pub fn erase_all<T>(tool: &mut T, write_flash_files: &[WriteFlashFile]) -> Result<()>
    where
        T: SifliToolTrait + RamCommand,
    {
        tool.check_cancelled()?;
        let progress = tool.progress();
        let spinner = progress.create_spinner(ProgressOperation::EraseAllRegions);

        let mut erase_address: Vec<u32> = Vec::new();
        for f in write_flash_files.iter() {
            tool.check_cancelled()?;
            let address = f.address & 0xFF00_0000;
            // 如果ERASE_ADDRESS中的地址已经被擦除过，则跳过
            if erase_address.contains(&address) {
                continue;
            }
            tool.command(Command::EraseAll { address: f.address })?;
            erase_address.push(address);
        }

        spinner.finish(ProgressStatus::Success);
        Ok(())
    }

    /// 验证指定范围的 CRC32。烧录文件时还需单独核对镜像尾部。
    pub fn verify<T>(tool: &mut T, address: u32, len: u32, crc: u32) -> Result<()>
    where
        T: SifliToolTrait + RamCommand,
    {
        FlashCheck {
            address,
            len,
            crc,
            source: None,
            trailer: None,
        }
        .verify(tool)
    }

    fn prepare_debug_sequence_replacement<T>(
        tool: &mut T,
        file: &WriteFlashFile,
    ) -> Result<Option<DebugSequenceReplacementInfo>>
    where
        T: SifliToolTrait + RamCommand,
    {
        if !tool.supports_debug_sequence_replacement()? {
            return Ok(None);
        }

        let info = DebugSequenceReplacementInfo::scan_file(&file.file)?;
        let response = tool.send_debug_sequence_replacement_info(&info)?;
        if response != Response::Ok {
            return Err(Error::protocol(format!(
                "burn_info rejected replacement table for 0x{:08X}: {response:?}",
                file.address
            )));
        }

        tracing::debug!(
            address = format_args!("0x{:08X}", file.address),
            replacement_count = info.len(),
            "prepared Debug IP-safe flash transfer"
        );
        Ok(Some(info))
    }

    /// 写入单个文件到Flash（非全擦除模式）
    pub fn write_file_incremental<T>(
        tool: &mut T,
        file: &WriteFlashFile,
        verify: bool,
    ) -> Result<()>
    where
        T: SifliToolTrait + RamCommand,
    {
        tool.check_cancelled()?;
        let mut check = FlashCheck::for_file(file)?;
        let size = u64::from(check.len);
        let progress = tool.progress();
        let re_download_spinner = progress.create_spinner(ProgressOperation::CheckRedownload {
            address: file.address,
            size,
        });

        if check.matches(tool)? {
            re_download_spinner.finish(ProgressStatus::Skipped);
            return Ok(());
        }

        re_download_spinner.finish(ProgressStatus::Required);
        let replacement_info = Self::prepare_debug_sequence_replacement(tool, file)?;

        let download_bar = progress.create_bar(
            size,
            ProgressOperation::WriteFlash {
                address: file.address,
                size,
            },
        );

        let res = tool.command(Command::WriteAndErase {
            address: file.address,
            len: check.len,
        })?;
        if res != Response::RxWait {
            return Err(Error::protocol(format!(
                "write flash failed to start at 0x{:08X}",
                file.address
            )));
        }

        let mut buffer = vec![0u8; 128 * 1024];
        let mut reader = BufReader::new(&file.file);
        reader.seek(SeekFrom::Start(0))?;
        let mut transfer_offset = 0u64;

        loop {
            tool.check_cancelled()?;
            let bytes_read = reader.read(&mut buffer)?;
            if bytes_read == 0 {
                break;
            }
            tool.check_cancelled()?;
            let data = &mut buffer[..bytes_read];
            if let Some(info) = &replacement_info {
                info.apply_to_chunk(transfer_offset, data);
            }
            let res = tool.send_data(data)?;
            if res == Response::RxWait {
                download_bar.inc(bytes_read as u64);
                transfer_offset += bytes_read as u64;
                continue;
            } else if res != Response::Ok {
                return Err(Error::protocol(format!(
                    "write flash failed during transfer at 0x{:08X}",
                    file.address
                )));
            }
        }

        download_bar.finish(ProgressStatus::Success);

        if verify {
            check.verify(tool)?;
        }

        Ok(())
    }

    /// 写入单个文件到Flash（全擦除模式）
    pub fn write_file_full_erase<T>(
        tool: &mut T,
        file: &WriteFlashFile,
        verify: bool,
        packet_size: usize,
    ) -> Result<()>
    where
        T: SifliToolTrait + RamCommand,
    {
        tool.check_cancelled()?;
        let mut check = FlashCheck::for_file(file)?;
        let size = u64::from(check.len);
        let replacement_info = Self::prepare_debug_sequence_replacement(tool, file)?;
        let progress = tool.progress();
        let download_bar = progress.create_bar(
            size,
            ProgressOperation::WriteFlash {
                address: file.address,
                size,
            },
        );

        let mut buffer = vec![0u8; packet_size];
        let mut reader = BufReader::new(&file.file);
        reader.seek(SeekFrom::Start(0))?;

        let mut address = file.address;
        let mut transfer_offset = 0u64;
        loop {
            tool.check_cancelled()?;
            let bytes_read = reader.read(&mut buffer)?;
            if bytes_read == 0 {
                break;
            }
            tool.check_cancelled()?;
            {
                let mut io = for_tool(tool);
                io.write_all(
                    Command::Write {
                        address,
                        len: bytes_read as u32,
                    }
                    .to_string()
                    .as_bytes(),
                )?;
                io.flush()?;
            }
            let data = &mut buffer[..bytes_read];
            if let Some(info) = &replacement_info {
                info.apply_to_chunk(transfer_offset, data);
            }
            let res = tool.send_data(data)?;
            if res != Response::Ok {
                return Err(Error::protocol(format!(
                    "write flash failed during transfer at 0x{:08X}",
                    address
                )));
            }
            address += bytes_read as u32;
            transfer_offset += bytes_read as u64;
            download_bar.inc(bytes_read as u64);
        }

        download_bar.finish(ProgressStatus::Success);

        if verify {
            check.verify(tool)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::serial_io::test_support::TestSerialPort;
    use crate::sf32lb57::SF32LB57Tool;
    use crate::{BeforeOperation, SifliToolBase};
    use std::io::Write;

    const ADDRESS: u32 = 0x1480_0000;

    fn image(value: u8) -> Vec<u8> {
        let mut data = vec![0; 8188];
        data[100] = value;
        let crc = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC).checksum(&data);
        data.extend_from_slice(&crc.to_le_bytes());
        data
    }

    fn write(data: &[u8], replies: &[u8], erase_all: bool, verify: bool) -> (Result<()>, Vec<u8>) {
        let (port, state) = TestSerialPort::from_bytes(replies);
        let mut tool = SF32LB57Tool {
            base: SifliToolBase::new_with_no_progress(
                String::new(),
                BeforeOperation::NoReset,
                "nor".into(),
                1_000_000,
                1,
                false,
            ),
            port: Box::new(port),
            debug_sequence_replacement_supported: Some(false),
        };
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(data).unwrap();
        file.rewind().unwrap();
        let file = WriteFlashFile {
            address: ADDRESS,
            crc32: Utils::get_file_crc32(&file).unwrap(),
            file,
        };
        let result = if erase_all {
            FlashWriter::write_file_full_erase(&mut tool, &file, verify, 128 * 1024)
        } else {
            FlashWriter::write_file_incremental(&mut tool, &file, verify)
        };
        let writes = state.lock().unwrap().writes.clone();
        (result, writes)
    }

    #[test]
    fn changed_crc_image_is_written_even_when_whole_file_crc_matches() {
        // The last two cases have a CRC whose last byte also looks like padding.
        for (value, pad, count) in [(1, 0, 0), (161, 0xff, 8192), (202, 0, 31)] {
            let mut old = image(0);
            let mut new = image(value);
            old.resize(8192 + count, pad);
            new.resize(8192 + count, pad);
            assert_eq!(Utils::calculate_crc32(&old), Utils::calculate_crc32(&new));
            let trailer = Utils::calculate_crc32(&new[8188..8192]);
            assert_ne!(Utils::calculate_crc32(&old[8188..8192]), trailer);

            let (result, writes) = write(&new, b"OKFailRX_WAITOK", false, false);
            result.unwrap();
            let expected = format!("burn_verify 0x14801ffc 0x00000004 0x{trailer:08x}\r");
            assert!(
                writes
                    .windows(expected.len())
                    .any(|s| s == expected.as_bytes())
            );
            assert!(writes.ends_with(&new));
        }
    }

    #[test]
    fn matching_image_is_skipped_and_short_files_need_only_one_check() {
        let data = image(1);
        for len in [0, 1, 3, 4, 5, data.len()] {
            let (result, writes) = write(&data[..len], b"OKOK", false, true);
            result.unwrap();
            let commands = String::from_utf8(writes).unwrap();
            let expected = if len > 4 { 2 } else { 1 };
            assert_eq!(commands.matches("burn_verify").count(), expected);
            assert!(!commands.contains("burn_erase_write"));
        }
    }

    #[test]
    fn post_write_verification_rejects_a_stale_trailer_in_both_modes() {
        for (erase_all, replies) in [
            (false, &b"FailRX_WAITOKOKFail"[..]),
            (false, &b"OKFailRX_WAITOKOKFail"[..]),
            (true, &b"OKOKFail"[..]),
        ] {
            let (result, _) = write(&image(1), replies, erase_all, true);
            assert!(matches!(result, Err(Error::Protocol(msg)) if msg.contains("verify failed")));
        }
    }
}
