//! The three ATA commands DiskForge sends to a drive, and the three ways of
//! sending them. All three commands only read: IDENTIFY DEVICE, SMART READ
//! DATA and SMART READ THRESHOLDS. Nothing that writes, erases, tests or
//! changes a setting can be expressed with [`AtaRead`].

use super::device::{ioctl, Handle};
use std::ffi::c_void;
use windows::Win32::System::IO::DeviceIoControl;

const IOCTL_ATA_PASS_THROUGH: u32 = 0x0004_D02C;
const IOCTL_SCSI_PASS_THROUGH: u32 = 0x0004_D004;
const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;

/// The read-only ATA commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtaRead {
    Identify,
    SmartData,
    SmartThresholds,
}

impl AtaRead {
    /// (features, sector count, LBA low, LBA mid, LBA high, command).
    fn registers(self) -> [u8; 6] {
        match self {
            AtaRead::Identify => [0x00, 1, 0, 0, 0, 0xEC],
            AtaRead::SmartData => [0xD0, 1, 1, 0x4F, 0xC2, 0xB0],
            AtaRead::SmartThresholds => [0xD1, 1, 1, 0x4F, 0xC2, 0xB0],
        }
    }
}

/// `ATA_PASS_THROUGH_EX` followed by one sector of data.
#[repr(C)]
struct AtaRequest {
    length: u16,
    flags: u16,
    path_id: u8,
    target_id: u8,
    lun: u8,
    reserved: u8,
    data_transfer_length: u32,
    timeout_s: u32,
    reserved2: u32,
    data_buffer_offset: usize,
    previous_task_file: [u8; 8],
    current_task_file: [u8; 8],
    data: [u8; 512],
}

/// Through the ATA pass-through of the Windows storage stack (SATA drives
/// on the standard drivers). Needs a handle with read and write access.
pub fn ata(handle: &Handle, cmd: AtaRead) -> Result<Vec<u8>, u32> {
    const DRDY_REQUIRED: u16 = 0x01;
    const DATA_IN: u16 = 0x02;
    let header = std::mem::offset_of!(AtaRequest, data);
    let [features, count, low, mid, high, command] = cmd.registers();
    let mut request = AtaRequest {
        length: header as u16,
        flags: DRDY_REQUIRED | DATA_IN,
        path_id: 0,
        target_id: 0,
        lun: 0,
        reserved: 0,
        data_transfer_length: 512,
        timeout_s: 5,
        reserved2: 0,
        data_buffer_offset: header,
        previous_task_file: [0; 8],
        current_task_file: [features, count, low, mid, high, 0xA0, command, 0],
        data: [0; 512],
    };
    let size = std::mem::size_of::<AtaRequest>() as u32;
    let pointer = &mut request as *mut AtaRequest as *mut c_void;
    let mut returned = 0u32;
    // SAFETY: the request is a plain repr(C) value that lives across the call;
    // the same buffer is used for input and output with its exact size.
    let result = unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_ATA_PASS_THROUGH,
            Some(pointer as *const c_void),
            size,
            Some(pointer),
            size,
            Some(&mut returned),
            None,
        )
    };
    result.map_err(|e| e.code().0 as u32)?;
    // Bit 0 of the status register: the drive rejected the command.
    if request.current_task_file[6] & 0x01 != 0 || (returned as usize) < header + 512 {
        return Err(0);
    }
    Ok(request.data.to_vec())
}

/// Through the older SMART request of the disk driver.
pub fn legacy(handle: &Handle, cmd: AtaRead) -> Result<Vec<u8>, u32> {
    let [features, count, low, mid, high, command] = cmd.registers();
    // SENDCMDINPARAMS: buffer size, the eight task-file registers, drive number.
    let mut input = [0u8; 32];
    input[..4].copy_from_slice(&512u32.to_le_bytes());
    input[4..12].copy_from_slice(&[features, count, low, mid, high, 0xA0, command, 0]);
    // SENDCMDOUTPARAMS: buffer size, driver status (12 bytes), data.
    let mut out = vec![0u8; 16 + 512];
    let n = ioctl(handle, SMART_RCV_DRIVE_DATA, &input, &mut out)?;
    if n < 16 + 512 || out[4] != 0 {
        return Err(0);
    }
    Ok(out[16..16 + 512].to_vec())
}

/// `SCSI_PASS_THROUGH` (64-bit layout).
#[repr(C)]
struct ScsiPassThrough {
    length: u16,
    scsi_status: u8,
    path_id: u8,
    target_id: u8,
    lun: u8,
    cdb_length: u8,
    sense_info_length: u8,
    data_in: u8,
    data_transfer_length: u32,
    timeout_s: u32,
    data_buffer_offset: usize,
    sense_info_offset: u32,
    cdb: [u8; 16],
}

#[repr(C)]
struct ScsiRequest {
    spt: ScsiPassThrough,
    sense: [u8; 32],
    data: [u8; 512],
}

/// The SCSI command block that carries an ATA command through a USB or SAS
/// bridge (SCSI / ATA Translation): ATA PASS-THROUGH (12) or (16).
pub fn sat_cdb(cmd: AtaRead, sixteen: bool) -> ([u8; 16], u8) {
    let [features, count, low, mid, high, command] = cmd.registers();
    // Protocol 4 (PIO data-in); transfer from the device, length in sectors,
    // taken from the sector count field.
    const PROTOCOL: u8 = 4 << 1;
    const FLAGS: u8 = 0x0E;
    let mut cdb = [0u8; 16];
    if sixteen {
        cdb[..15].copy_from_slice(&[
            0x85, PROTOCOL, FLAGS, 0, features, 0, count, 0, low, 0, mid, 0, high, 0xA0, command,
        ]);
        (cdb, 16)
    } else {
        cdb[..12].copy_from_slice(&[0xA1, PROTOCOL, FLAGS, features, count, low, mid, high, 0xA0, command, 0, 0]);
        (cdb, 12)
    }
}

/// Through a USB (or other SCSI) bridge that translates ATA commands.
/// Needs a handle with read and write access.
pub fn sat(handle: &Handle, cmd: AtaRead, sixteen: bool) -> Result<Vec<u8>, u32> {
    const DATA_IN: u8 = 1;
    let (cdb, cdb_length) = sat_cdb(cmd, sixteen);
    let mut request = ScsiRequest {
        spt: ScsiPassThrough {
            length: std::mem::size_of::<ScsiPassThrough>() as u16,
            scsi_status: 0,
            path_id: 0,
            target_id: 0,
            lun: 0,
            cdb_length,
            sense_info_length: 32,
            data_in: DATA_IN,
            data_transfer_length: 512,
            timeout_s: 5,
            data_buffer_offset: std::mem::offset_of!(ScsiRequest, data),
            sense_info_offset: std::mem::offset_of!(ScsiRequest, sense) as u32,
            cdb,
        },
        sense: [0; 32],
        data: [0; 512],
    };
    let size = std::mem::size_of::<ScsiRequest>() as u32;
    let pointer = &mut request as *mut ScsiRequest as *mut c_void;
    let mut returned = 0u32;
    // SAFETY: as in `ata`: one repr(C) buffer of the exact size passed.
    let result = unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_SCSI_PASS_THROUGH,
            Some(pointer as *const c_void),
            size,
            Some(pointer),
            size,
            Some(&mut returned),
            None,
        )
    };
    result.map_err(|e| e.code().0 as u32)?;
    if request.spt.scsi_status != 0 || request.spt.data_transfer_length < 512 {
        return Err(0);
    }
    Ok(request.data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_read_commands_exist() {
        // IDENTIFY DEVICE and SMART (B0h) with the two read sub-commands.
        for cmd in [AtaRead::Identify, AtaRead::SmartData, AtaRead::SmartThresholds] {
            let r = cmd.registers();
            match r[5] {
                0xEC => assert_eq!(cmd, AtaRead::Identify),
                0xB0 => {
                    assert!(r[0] == 0xD0 || r[0] == 0xD1, "only READ DATA / READ THRESHOLDS");
                    assert_eq!((r[3], r[4]), (0x4F, 0xC2));
                }
                other => panic!("unexpected command {other:#x}"),
            }
        }
    }

    #[test]
    fn sat_command_blocks() {
        let (cdb, len) = sat_cdb(AtaRead::SmartData, false);
        assert_eq!(len, 12);
        assert_eq!(&cdb[..10], &[0xA1, 0x08, 0x0E, 0xD0, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0]);
        let (cdb, len) = sat_cdb(AtaRead::Identify, true);
        assert_eq!(len, 16);
        assert_eq!(cdb[0], 0x85);
        assert_eq!(cdb[14], 0xEC);
        assert_eq!(cdb[2], 0x0E, "data comes from the device");
    }

    #[test]
    fn structure_layout_matches_windows() {
        assert_eq!(std::mem::size_of::<ScsiPassThrough>(), 56);
        assert_eq!(std::mem::offset_of!(ScsiPassThrough, data_transfer_length), 12);
        assert_eq!(std::mem::offset_of!(ScsiPassThrough, data_buffer_offset), 24);
        assert_eq!(std::mem::offset_of!(ScsiPassThrough, cdb), 36);
        assert_eq!(std::mem::offset_of!(AtaRequest, data_buffer_offset), 24);
        assert_eq!(std::mem::offset_of!(AtaRequest, data), 48);
    }
}
