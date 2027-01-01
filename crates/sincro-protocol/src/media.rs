use crate::{
    DEFAULT_REASSEMBLY_DEADLINE_MS, MAX_ACCESS_UNIT_BYTES, MAX_PENDING_REASSEMBLY_FRAMES,
    ProtocolError, StreamId,
};
use bytes::{BufMut, Bytes, BytesMut};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const MEDIA_MAGIC: [u8; 4] = *b"SNM1";
pub const MEDIA_HEADER_LEN: usize = 50;

pub const FLAG_IDR: u8 = 0b0000_0001;
pub const FLAG_HAS_SPS_PPS: u8 = 0b0000_0010;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaFragmentHeader {
    pub stream_id: StreamId,
    pub epoch: u32,
    pub frame_seq: u64,
    pub capture_pts_us: u64,
    pub flags: u8,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub frame_size: u32,
}

impl MediaFragmentHeader {
    pub fn is_idr(&self) -> bool {
        (self.flags & FLAG_IDR) != 0
    }

    pub fn write_to(&self, dst: &mut BytesMut) {
        dst.put_slice(&MEDIA_MAGIC);
        dst.put_slice(self.stream_id.as_bytes());
        dst.put_u32_le(self.epoch);
        dst.put_u64_le(self.frame_seq);
        dst.put_u64_le(self.capture_pts_us);
        dst.put_u8(self.flags);
        dst.put_u8(0); // reserved
        dst.put_u16_le(self.fragment_index);
        dst.put_u16_le(self.fragment_count);
        dst.put_u32_le(self.frame_size);
    }

    pub fn parse_header(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() < MEDIA_HEADER_LEN {
            return Err(ProtocolError::Truncated);
        }
        if buf[0..4] != MEDIA_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let stream_bytes: [u8; 16] = buf[4..20]
            .try_into()
            .map_err(|_| ProtocolError::Truncated)?;
        let stream_id = Uuid::from_bytes(stream_bytes);
        let epoch = u32::from_le_bytes(
            buf[20..24]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let frame_seq = u64::from_le_bytes(
            buf[24..32]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let capture_pts_us = u64::from_le_bytes(
            buf[32..40]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let flags = buf[40];
        let fragment_index = u16::from_le_bytes(
            buf[42..44]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let fragment_count = u16::from_le_bytes(
            buf[44..46]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let frame_size = u32::from_le_bytes(
            buf[46..50]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );

        // Validate BEFORE any allocation.
        if frame_size == 0 || (frame_size as usize) > MAX_ACCESS_UNIT_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                size: frame_size as usize,
                limit: MAX_ACCESS_UNIT_BYTES,
            });
        }
        if fragment_count == 0 || fragment_index >= fragment_count {
            return Err(ProtocolError::InvalidFragment(
                "índice de fragmento fora dos limites",
            ));
        }
        Ok(Self {
            stream_id,
            epoch,
            frame_seq,
            capture_pts_us,
            flags,
            fragment_index,
            fragment_count,
            frame_size,
        })
    }

    pub fn parse(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        let header = Self::parse_header(buf)?;
        let payload = &buf[MEDIA_HEADER_LEN..];
        if payload.is_empty() || payload.len() > header.frame_size as usize {
            return Err(ProtocolError::InvalidFragment(
                "tamanho do fragmento inválido",
            ));
        }
        Ok((header, payload))
    }
}

/// Splits an H.264 Annex B access unit into datagrams fitting within `max_datagram_size`.
pub fn fragment_access_unit(
    stream_id: StreamId,
    epoch: u32,
    frame_seq: u64,
    capture_pts_us: u64,
    flags: u8,
    access_unit: &[u8],
    max_datagram_size: usize,
) -> Result<Vec<Bytes>, ProtocolError> {
    if access_unit.is_empty() || access_unit.len() > MAX_ACCESS_UNIT_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            size: access_unit.len(),
            limit: MAX_ACCESS_UNIT_BYTES,
        });
    }
    if max_datagram_size <= MEDIA_HEADER_LEN + 16 {
        return Err(ProtocolError::InvalidFragment(
            "MTU de datagrama muito pequeno",
        ));
    }
    let chunk_cap = max_datagram_size - MEDIA_HEADER_LEN;
    let total_chunks = access_unit.len().div_ceil(chunk_cap);
    if total_chunks > u16::MAX as usize {
        return Err(ProtocolError::InvalidFragment("muitos fragmentos"));
    }
    let fragment_count = total_chunks as u16;
    let frame_size = access_unit.len() as u32;

    let mut out = Vec::with_capacity(total_chunks);
    for (idx, chunk) in access_unit.chunks(chunk_cap).enumerate() {
        let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN + chunk.len());
        let hdr = MediaFragmentHeader {
            stream_id,
            epoch,
            frame_seq,
            capture_pts_us,
            flags,
            fragment_index: idx as u16,
            fragment_count,
            frame_size,
        };
        hdr.write_to(&mut buf);
        buf.put_slice(chunk);
        out.push(buf.freeze());
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct ReassembledFrame {
    pub stream_id: StreamId,
    pub epoch: u32,
    pub frame_seq: u64,
    pub capture_pts_us: u64,
    pub is_idr: bool,
    pub data: Bytes,
}

#[derive(Debug)]
struct PendingFrame {
    epoch: u32,
    capture_pts_us: u64,
    flags: u8,
    frame_size: usize,
    fragment_count: usize,
    chunks: Vec<Option<Bytes>>,
    received_chunks: usize,
    received_bytes: usize,
    created_at: Instant,
}

#[derive(Debug)]
pub struct ReassemblyOutcome {
    pub completed: Option<ReassembledFrame>,
    pub dropped_incomplete: usize,
    pub needs_keyframe: bool,
}

/// Bounded per-stream reassembler with strict memory, count, epoch, and deadline limits.
pub struct FrameReassembler {
    stream_id: StreamId,
    current_epoch: u32,
    last_completed_seq: Option<u64>,
    pending: BTreeMap<u64, PendingFrame>,
    deadline: Duration,
    max_total_bytes: usize,
    current_total_bytes: usize,
}

impl FrameReassembler {
    pub fn new(stream_id: StreamId) -> Self {
        Self {
            stream_id,
            current_epoch: 0,
            last_completed_seq: None,
            pending: BTreeMap::new(),
            deadline: Duration::from_millis(DEFAULT_REASSEMBLY_DEADLINE_MS),
            max_total_bytes: MAX_ACCESS_UNIT_BYTES * 2,
            current_total_bytes: 0,
        }
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn reset_epoch(&mut self, epoch: u32) {
        self.current_epoch = epoch;
        self.last_completed_seq = None;
        self.pending.clear();
        self.current_total_bytes = 0;
    }

    pub fn push_datagram(
        &mut self,
        datagram: &[u8],
        now: Instant,
    ) -> Result<ReassemblyOutcome, ProtocolError> {
        let (hdr, payload) = MediaFragmentHeader::parse(datagram)?;
        if hdr.stream_id != self.stream_id {
            return Err(ProtocolError::InvalidFragment("stream_id diferente"));
        }
        if hdr.epoch < self.current_epoch {
            return Ok(ReassemblyOutcome {
                completed: None,
                dropped_incomplete: 0,
                needs_keyframe: false,
            });
        }
        if hdr.epoch > self.current_epoch {
            self.reset_epoch(hdr.epoch);
        }

        let mut dropped = self.evict_expired(now);

        if let Some(last_seq) = self.last_completed_seq
            && hdr.frame_seq <= last_seq
        {
            return Ok(ReassemblyOutcome {
                completed: None,
                dropped_incomplete: dropped,
                needs_keyframe: false,
            });
        }

        if !self.pending.contains_key(&hdr.frame_seq) {
            while self.pending.len() >= MAX_PENDING_REASSEMBLY_FRAMES {
                if let Some((&oldest_seq, _)) = self.pending.iter().next() {
                    if let Some(removed) = self.pending.remove(&oldest_seq) {
                        self.current_total_bytes = self
                            .current_total_bytes
                            .saturating_sub(removed.received_bytes);
                        dropped += 1;
                    }
                } else {
                    break;
                }
            }
            self.pending.insert(
                hdr.frame_seq,
                PendingFrame {
                    epoch: hdr.epoch,
                    capture_pts_us: hdr.capture_pts_us,
                    flags: hdr.flags,
                    frame_size: hdr.frame_size as usize,
                    fragment_count: hdr.fragment_count as usize,
                    chunks: vec![None; hdr.fragment_count as usize],
                    received_chunks: 0,
                    received_bytes: 0,
                    created_at: now,
                },
            );
        }

        let Some(entry) = self.pending.get_mut(&hdr.frame_seq) else {
            return Ok(ReassemblyOutcome {
                completed: None,
                dropped_incomplete: dropped,
                needs_keyframe: dropped > 0,
            });
        };

        if entry.fragment_count != hdr.fragment_count as usize
            || entry.frame_size != hdr.frame_size as usize
            || entry.epoch != hdr.epoch
        {
            return Err(ProtocolError::InvalidFragment(
                "metadados inconsistentes no frame",
            ));
        }

        let idx = hdr.fragment_index as usize;
        if entry.chunks[idx].is_some() {
            return Ok(ReassemblyOutcome {
                completed: None,
                dropped_incomplete: dropped,
                needs_keyframe: dropped > 0,
            });
        }

        if self.current_total_bytes.saturating_add(payload.len()) > self.max_total_bytes {
            self.pending.remove(&hdr.frame_seq);
            return Err(ProtocolError::PayloadTooLarge {
                size: self.current_total_bytes + payload.len(),
                limit: self.max_total_bytes,
            });
        }

        entry.chunks[idx] = Some(Bytes::copy_from_slice(payload));
        entry.received_chunks += 1;
        entry.received_bytes += payload.len();
        self.current_total_bytes += payload.len();

        let is_complete = entry.received_chunks == entry.fragment_count;
        if !is_complete {
            return Ok(ReassemblyOutcome {
                completed: None,
                dropped_incomplete: dropped,
                needs_keyframe: dropped > 0,
            });
        }

        let finished = self
            .pending
            .remove(&hdr.frame_seq)
            .ok_or(ProtocolError::Truncated)?;
        self.current_total_bytes = self
            .current_total_bytes
            .saturating_sub(finished.received_bytes);

        if finished.received_bytes != finished.frame_size {
            return Err(ProtocolError::InvalidFragment(
                "soma dos fragmentos não bate com frame_size",
            ));
        }

        let mut assembled = BytesMut::with_capacity(finished.frame_size);
        for chunk in finished.chunks.into_iter().flatten() {
            assembled.put_slice(&chunk);
        }

        // Drop any older incomplete frames once a newer frame completes.
        let stale_seqs: Vec<u64> = self
            .pending
            .keys()
            .copied()
            .filter(|&seq| seq < hdr.frame_seq)
            .collect();
        for seq in stale_seqs {
            if let Some(removed) = self.pending.remove(&seq) {
                self.current_total_bytes = self
                    .current_total_bytes
                    .saturating_sub(removed.received_bytes);
                dropped += 1;
            }
        }

        let gap = self
            .last_completed_seq
            .is_some_and(|prev| hdr.frame_seq > prev + 1);
        self.last_completed_seq = Some(hdr.frame_seq);

        Ok(ReassemblyOutcome {
            completed: Some(ReassembledFrame {
                stream_id: self.stream_id,
                epoch: finished.epoch,
                frame_seq: hdr.frame_seq,
                capture_pts_us: finished.capture_pts_us,
                is_idr: (finished.flags & FLAG_IDR) != 0,
                data: assembled.freeze(),
            }),
            dropped_incomplete: dropped,
            needs_keyframe: (dropped > 0 || gap) && (finished.flags & FLAG_IDR) == 0,
        })
    }

    pub fn evict_expired(&mut self, now: Instant) -> usize {
        let expired: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| now.saturating_duration_since(p.created_at) >= self.deadline)
            .map(|(&seq, _)| seq)
            .collect();
        let count = expired.len();
        for seq in expired {
            if let Some(removed) = self.pending.remove(&seq) {
                self.current_total_bytes = self
                    .current_total_bytes
                    .saturating_sub(removed.received_bytes);
            }
        }
        count
    }
}

/// Inspects H.264 Annex B NAL units to detect IDR (type 5) and SPS/PPS (types 7/8).
pub fn inspect_h264_annex_b(data: &[u8]) -> (bool, bool) {
    let mut is_idr = false;
    let mut has_sps_pps = false;
    let mut i = 0;
    while i + 3 < data.len() {
        let start_len = if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else if i + 4 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_pos = i + start_len;
        if nal_pos < data.len() {
            let nal_type = data[nal_pos] & 0x1F;
            if nal_type == 5 {
                is_idr = true;
            } else if nal_type == 7 || nal_type == 8 {
                has_sps_pps = true;
            }
        }
        i = nal_pos + 1;
    }
    (is_idr, has_sps_pps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_reassemble_out_of_order_and_duplicates() {
        let stream_id = Uuid::new_v4();
        let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
        let frags = fragment_access_unit(stream_id, 1, 1, 1000, FLAG_IDR, &payload, 1200).unwrap();
        assert!(frags.len() > 5);

        let mut reasm = FrameReassembler::new(stream_id);
        let now = Instant::now();

        // Feed in reverse order + duplicate first fragment.
        let mut completed = None;
        for f in frags.iter().rev() {
            let out = reasm.push_datagram(f, now).unwrap();
            if out.completed.is_some() {
                completed = out.completed;
            }
        }
        let dup_out = reasm.push_datagram(&frags[0], now).unwrap();
        assert!(dup_out.completed.is_none());

        let frame = completed.expect("frame should complete");
        assert!(frame.is_idr);
        assert_eq!(frame.data.as_ref(), payload.as_slice());
    }

    #[test]
    fn loss_triggers_needs_keyframe_and_bounded_eviction() {
        let stream_id = Uuid::new_v4();
        let mut reasm = FrameReassembler::new(stream_id);
        let t0 = Instant::now();

        let f1 = fragment_access_unit(stream_id, 1, 1, 100, FLAG_IDR, &[1u8; 2500], 1200).unwrap();
        // Drop fragment 1 of frame 1.
        let _ = reasm.push_datagram(&f1[0], t0).unwrap();

        // Frame 2 arrives complete (non-IDR) after deadline.
        let f2 = fragment_access_unit(stream_id, 1, 2, 200, 0, &[2u8; 500], 1200).unwrap();
        let out = reasm
            .push_datagram(&f2[0], t0 + Duration::from_millis(250))
            .unwrap();
        assert!(out.completed.is_some());
        assert_eq!(out.dropped_incomplete, 1);
        assert!(out.needs_keyframe);
    }

    #[test]
    fn adversarial_fragments_never_panic_or_overallocate() {
        let stream_id = Uuid::new_v4();
        let mut reasm = FrameReassembler::new(stream_id);
        let now = Instant::now();

        // Claim 100 MiB frame in header.
        let mut bad = BytesMut::with_capacity(64);
        bad.put_slice(&MEDIA_MAGIC);
        bad.put_slice(stream_id.as_bytes());
        bad.put_u32_le(1);
        bad.put_u64_le(1);
        bad.put_u64_le(0);
        bad.put_u8(0);
        bad.put_u8(0);
        bad.put_u16_le(0);
        bad.put_u16_le(1);
        bad.put_u32_le(100 * 1024 * 1024);
        bad.put_slice(&[0u8; 10]);
        assert!(MediaFragmentHeader::parse_header(&bad[..MEDIA_HEADER_LEN]).is_err());
        assert!(reasm.push_datagram(&bad, now).is_err());

        // Fuzz short/corrupt buffers.
        for len in 0..=64 {
            let junk = vec![0xAAu8; len];
            let _ = reasm.push_datagram(&junk, now);
        }
    }

    #[test]
    fn annex_b_detection() {
        let sample = [
            0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F, // SPS
            0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80, // PPS
            0, 0, 0, 1, 0x65, 0x88, 0x84, // IDR
        ];
        assert_eq!(inspect_h264_annex_b(&sample), (true, true));
    }
}
