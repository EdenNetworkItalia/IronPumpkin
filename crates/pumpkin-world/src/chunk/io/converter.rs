use std::path::{Path, PathBuf};

use bytes::Bytes;
use pumpkin_config::chunk::{AnvilChunkConfig, ChunkConfig};
use pumpkin_util::math::vector2::Vector2;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use thiserror::Error;
use tracing::{error, warn};

use crate::{
    chunk::{
        ChunkData, ChunkEntityData, ChunkParsingError, ChunkReadingError, ChunkWritingError,
        format::{
            PUMP_CHUNK_VERSION,
            anvil::{AnvilRegion, CHUNK_COUNT, SingleChunkDataSerializer},
            linear::LinearV2File,
            pump::{PUMP_CHUNK_MAGIC, PumpFile},
        },
        io::{RegionFile, chunk_of, quarantine::keep_record, sync_folder},
    },
    data::safe_file::move_unreadable,
};

#[derive(Error, Debug)]
pub enum ChunkConversionError {
    #[error("Failed reading source chunk: {0}")]
    Read(#[from] ChunkReadingError),
    #[error("Failed writing target chunk: {0}")]
    Write(#[from] ChunkWritingError),
    #[error("I/O error during conversion: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionFormat {
    Anvil,
    Linear,
    Pump,
}

impl RegionFormat {
    #[must_use]
    pub const fn from_config(config: &ChunkConfig) -> Self {
        match config {
            ChunkConfig::Anvil(_) => Self::Anvil,
            ChunkConfig::Linear => Self::Linear,
            ChunkConfig::Pump => Self::Pump,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Anvil => "anvil",
            Self::Linear => "linear",
            Self::Pump => "pump",
        }
    }

    #[must_use]
    pub fn file_name(self, region: Vector2<i32>) -> String {
        match self {
            Self::Anvil => AnvilRegion::file_name(region),
            Self::Linear => LinearV2File::file_name(region),
            Self::Pump => PumpFile::file_name(region),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConversionStats {
    pub regions_converted: usize,
    pub chunks_converted: usize,
}

impl ConversionStats {
    const fn add(&mut self, other: Self) {
        self.regions_converted += other.regions_converted;
        self.chunks_converted += other.chunks_converted;
    }
}

/// Parses a region filename (`r.<x>.<z>.<ext>`) into its region coordinates and format.
#[must_use]
pub fn parse_region_file_name(file_name: &str) -> Option<(Vector2<i32>, RegionFormat)> {
    let rest = file_name.strip_prefix("r.")?;
    let (x_str, rest) = rest.split_once('.')?;
    let (z_str, ext) = rest.split_once('.')?;
    let x = x_str.parse::<i32>().ok()?;
    let z = z_str.parse::<i32>().ok()?;
    let format = match ext {
        "mca" => RegionFormat::Anvil,
        "linear" => RegionFormat::Linear,
        "pump" => RegionFormat::Pump,
        _ => return None,
    };
    Some((Vector2::new(x, z), format))
}

fn transcode_payload(
    payload: Bytes,
    chunk_pos: Vector2<i32>,
    dst_format: RegionFormat,
) -> Result<Bytes, ChunkConversionError> {
    match dst_format {
        RegionFormat::Pump => {
            if !payload.starts_with(&PUMP_CHUNK_MAGIC) {
                match ChunkData::from_bytes_to_rewrite(&payload, chunk_pos) {
                    Ok(chunk) => {
                        if crate::attachments::bytes_hold_attachments(&payload) {
                            crate::attachments::warn_pump_drop((chunk_pos.x, chunk_pos.y));
                        }
                        return chunk.internal_to_pump_bytes().map_err(|err| {
                            ChunkWritingError::ChunkSerializingError(err.to_string()).into()
                        });
                    }
                    Err(err @ ChunkParsingError::UnsupportedDataVersion(_)) => {
                        return Err(ChunkReadingError::ParsingError(err).into());
                    }
                    Err(_) => {
                        if let Err(err) = ChunkEntityData::from_bytes(&payload, chunk_pos)
                            && err.is_unsupported_version()
                        {
                            return Err(err.into());
                        }
                    }
                }
            }
        }
        RegionFormat::Anvil | RegionFormat::Linear => {
            if payload.starts_with(&PUMP_CHUNK_MAGIC) {
                return Ok(ChunkData::pump_to_anvil_bytes(&payload, chunk_pos)
                    .map_err(ChunkReadingError::ParsingError)?);
            }
        }
    }
    Ok(payload)
}

/// The stored chunks of a region file. A chunk that a damaged file lost is not among them.
fn stored_chunks<R: RegionFile>(file: &R) -> Result<Vec<(usize, R::Raw)>, ChunkReadingError> {
    (0..CHUNK_COUNT)
        .filter_map(|index| match file.read_chunk(index) {
            Ok(raw) => Some(Ok((index, raw?))),
            Err(err) if err.may_replace() => None,
            Err(err) => Some(Err(err)),
        })
        .collect()
}

struct Transcoded {
    count: usize,
    /// The source held data that did not reach the target.
    source_damaged: bool,
}

/// Copies the stored chunk that loses against the one of the other file.
fn keep_loser<R: RegionFile>(
    raw: &R::Raw,
    loser: &Path,
    winner: &Path,
    chunk: Vector2<i32>,
) -> std::io::Result<()> {
    if let Some(kept) = keep_record(loser, chunk, &R::stored_parts(raw))? {
        warn!(
            "Chunk ({}, {}) of {} takes the place of the one of {}, which is kept as {}",
            chunk.x,
            chunk.y,
            winner.display(),
            loser.display(),
            kept.display()
        );
    }
    Ok(())
}

fn transcode_chunks<Src: RegionFile, Dst: RegionFile>(
    (src, src_path): (&Src, &Path),
    (dst, dst_path): (&mut Dst, &Path),
    region: Vector2<i32>,
    dst_format: RegionFormat,
    dst_config: &Dst::Config,
    src_overwrites_dst: bool,
) -> Result<Transcoded, ChunkConversionError> {
    let source = stored_chunks(src)?;
    let target: FxHashMap<_, _> = stored_chunks(dst)?.into_iter().collect();

    let transcoded = source
        .into_par_iter()
        .map(|(index, raw)| {
            let chunk_pos = chunk_of(region, index);
            let stored = target.get(&index);
            let stored_payload = stored.map(|raw| Dst::decode_chunk(raw.clone()));
            let source_wins = src_overwrites_dst
                || match &stored_payload {
                    None => true,
                    Some(Ok(_)) => false,
                    Some(Err(err)) => err.may_replace(),
                };
            let payload = Src::decode_chunk(raw.clone())
                .map_err(ChunkConversionError::from)
                .and_then(|decoded| transcode_payload(decoded, chunk_pos, dst_format));
            match payload {
                Err(ChunkConversionError::Read(err)) if err.may_replace() => {
                    error!(
                        "Chunk ({}, {}) of {} does not read, so {} does not get it: {err}",
                        chunk_pos.x,
                        chunk_pos.y,
                        src_path.display(),
                        dst_path.display()
                    );
                    Ok((None, true))
                }
                Ok(payload) if matches!(&stored_payload, Some(Ok(same)) if *same == payload) => {
                    Ok((None, false))
                }
                _ if !source_wins => {
                    keep_loser::<Src>(&raw, src_path, dst_path, chunk_pos)?;
                    Ok((None, false))
                }
                Ok(payload) => {
                    if let Some(stored) = stored {
                        keep_loser::<Dst>(stored, dst_path, src_path, chunk_pos)?;
                    }
                    let encoded = Dst::encode_chunk(payload, dst_config)?;
                    Ok((Some((index, encoded)), false))
                }
                Err(err) => Err(err),
            }
        })
        .collect::<Result<Vec<_>, ChunkConversionError>>()?;

    let mut source_damaged = src.guard().is_damaged();
    let mut count = 0;
    for (chunk, damaged) in transcoded {
        source_damaged |= damaged;
        if let Some((index, chunk)) = chunk {
            dst.stage_chunk(index, chunk);
            count += 1;
        }
    }
    if dst.has_staged() {
        dst.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(Transcoded {
        count,
        source_damaged,
    })
}

fn convert_into_dst<Dst: RegionFile>(
    src_path: &Path,
    src_format: RegionFormat,
    dst_path: &Path,
    dst_format: RegionFormat,
    region: Vector2<i32>,
    dst_config: &Dst::Config,
    remove_source: bool,
) -> Result<usize, ChunkConversionError> {
    if src_path == dst_path {
        return Ok(0);
    }

    let src_mtime = std::fs::metadata(src_path).and_then(|m| m.modified()).ok();
    let dst_mtime = std::fs::metadata(dst_path).and_then(|m| m.modified()).ok();
    let src_overwrites_dst = match (src_mtime, dst_mtime) {
        (Some(s), Some(d)) => s >= d,
        _ => true,
    };

    let mut dst = Dst::open(dst_path, region)?;
    let mut external_files = Vec::new();
    let transcoded = match src_format {
        RegionFormat::Anvil => {
            let src = AnvilRegion::open(src_path, region)?;
            src.check_before_write()?;
            if remove_source {
                external_files = src.external_chunk_paths();
            }
            transcode_chunks(
                (&src, src_path),
                (&mut dst, dst_path),
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
        RegionFormat::Linear => {
            let src = LinearV2File::open(src_path, region)?;
            transcode_chunks(
                (&src, src_path),
                (&mut dst, dst_path),
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
        RegionFormat::Pump => {
            let src = PumpFile::open(src_path, region)?;
            transcode_chunks(
                (&src, src_path),
                (&mut dst, dst_path),
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
    };
    drop(dst);

    if remove_source && transcoded.source_damaged {
        // Its `.mcc` files stay too, because the damage can hide which of them it needs.
        let kept = move_unreadable(src_path)?;
        src_path.parent().map_or(Ok(()), sync_folder)?;
        error!(
            "Region file {} is damaged. {} has the chunks that read, and the file is kept as {}",
            src_path.display(),
            dst_path.display(),
            kept.display()
        );
    } else if remove_source {
        std::fs::remove_file(src_path)?;
        // After a power cut, the source must not come back without its `.mcc` files.
        src_path.parent().map_or(Ok(()), sync_folder)?;
        for external in external_files {
            if let Err(err) = std::fs::remove_file(&external)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                warn!(
                    "Failed to remove external chunk {}: {err}",
                    external.display()
                );
            }
        }
    }

    Ok(transcoded.count)
}

/// Converts a single region file at `src_path` into the format configured by `target`.
pub fn convert_region(
    src_path: &Path,
    src_format: RegionFormat,
    region: Vector2<i32>,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<usize, ChunkConversionError> {
    let dst_format = RegionFormat::from_config(target);
    if src_format == dst_format {
        return Ok(0);
    }
    let dst_path = src_path.with_file_name(dst_format.file_name(region));
    match target {
        ChunkConfig::Anvil(config) => convert_into_dst::<AnvilRegion>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            config,
            remove_source,
        ),
        ChunkConfig::Linear => convert_into_dst::<LinearV2File>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            &(),
            remove_source,
        ),
        ChunkConfig::Pump => convert_into_dst::<PumpFile>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            &(),
            remove_source,
        ),
    }
}

fn is_legacy_pump_chunk(payload: &[u8]) -> bool {
    payload.starts_with(&PUMP_CHUNK_MAGIC)
        && payload.get(4).is_some_and(|&v| v < PUMP_CHUNK_VERSION)
}

/// Drops a chunk that this build cannot read from an in-place upgrade, so the stored chunk stays
/// as it is. The level reads it later, when the mods have registered their content, or refuses
/// it. Vanilla `WorldUpgrader` also goes on after a chunk that fails.
fn skip_unreadable<T>(
    upgraded: Result<T, ChunkReadingError>,
    chunk_pos: Vector2<i32>,
) -> Result<Option<T>, ChunkReadingError> {
    match upgraded {
        Ok(upgraded) => Ok(Some(upgraded)),
        Err(err @ ChunkReadingError::IoError(_)) => Err(err),
        Err(err) => {
            warn!(
                "Chunk {}, {} stays as it is stored: {err}",
                chunk_pos.x, chunk_pos.y
            );
            Ok(None)
        }
    }
}

fn upgrade_pump_region(path: &Path, region: Vector2<i32>) -> Result<usize, ChunkConversionError> {
    let mut file = match PumpFile::open(path, region) {
        // The level refuses the chunks of this region.
        Err(err) if err.is_unsupported_version() => {
            warn!("Region file {} stays as it is: {err}", path.display());
            return Ok(0);
        }
        file => file?,
    };
    let raw_chunks = stored_chunks(&file)?;

    let upgraded: Result<Vec<Option<(usize, Bytes)>>, ChunkConversionError> = raw_chunks
        .into_par_iter()
        .map(|(index, raw)| {
            let chunk_pos = chunk_of(region, index);
            let Some(payload) = skip_unreadable(PumpFile::decode_chunk(raw), chunk_pos)? else {
                return Ok(None);
            };
            if !is_legacy_pump_chunk(&payload) {
                return Ok(None);
            }
            let Some(pump_bytes) = skip_unreadable(
                ChunkData::upgrade_pump_chunk_bytes(&payload, chunk_pos)
                    .map_err(ChunkReadingError::ParsingError),
                chunk_pos,
            )?
            else {
                return Ok(None);
            };
            let encoded = PumpFile::encode_chunk(pump_bytes, &())?;
            Ok(Some((index, encoded)))
        })
        .collect();
    let upgraded: Vec<(usize, Bytes)> = upgraded?.into_iter().flatten().collect();
    let count = upgraded.len();
    for (index, chunk) in upgraded {
        file.stage_chunk(index, chunk);
    }
    if file.has_staged() {
        file.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(count)
}

fn discover_dimension_folders(root_folder: &Path) -> Vec<PathBuf> {
    let mut dim_folders = vec![
        root_folder.to_path_buf(),
        root_folder.join("DIM-1"),
        root_folder.join("DIM1"),
    ];

    let dimensions_dir = root_folder.join("dimensions");
    if let Ok(namespaces) = std::fs::read_dir(&dimensions_dir) {
        for ns_entry in namespaces.flatten() {
            if let Ok(dims) = std::fs::read_dir(ns_entry.path()) {
                for dim_entry in dims.flatten() {
                    dim_folders.push(dim_entry.path());
                }
            }
        }
    }
    dim_folders
}

/// Upgrades any legacy `PCHK` v1/v2/v3 chunks in `.pump` region files under `root_folder` to v4.
/// A chunk that this build cannot read stays as it is.
pub fn upgrade_pump_world(root_folder: &Path) -> Result<ConversionStats, ChunkConversionError> {
    let mut pump_regions = Vec::new();
    for dim_folder in discover_dimension_folders(root_folder) {
        let region_dir = dim_folder.join("region");
        let Ok(entries) = std::fs::read_dir(&region_dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry?;
            let file_name = entry.file_name();
            if let Some(name_str) = file_name.to_str()
                && let Some((region, RegionFormat::Pump)) = parse_region_file_name(name_str)
            {
                pump_regions.push((entry.path(), region));
            }
        }
    }

    if pump_regions.is_empty() {
        return Ok(ConversionStats::default());
    }

    let counts: Result<Vec<usize>, ChunkConversionError> = pump_regions
        .into_par_iter()
        .map(|(path, region)| upgrade_pump_region(&path, region))
        .collect();
    let counts = counts?;

    Ok(ConversionStats {
        regions_converted: counts.iter().filter(|&&c| c > 0).count(),
        chunks_converted: counts.into_iter().sum(),
    })
}

fn force_upgrade_region_file<R: RegionFile>(
    path: &Path,
    region: Vector2<i32>,
    config: &R::Config,
    is_entities: bool,
    is_pump: bool,
) -> Result<usize, ChunkConversionError> {
    let mut file = R::open(path, region)?;
    let raw_chunks = stored_chunks(&file)?;

    let upgraded = raw_chunks
        .into_par_iter()
        .map(|(index, raw)| {
            let chunk_pos = chunk_of(region, index);
            let Some(payload) = skip_unreadable(R::decode_chunk(raw), chunk_pos)? else {
                return Ok(None);
            };
            let out_payload = if is_entities {
                let Some(entity_chunk) =
                    skip_unreadable(ChunkEntityData::from_bytes(&payload, chunk_pos), chunk_pos)?
                else {
                    return Ok(None);
                };
                entity_chunk.to_bytes().map_err(|err| {
                    ChunkWritingError::IoError(std::io::Error::other(err.to_string()))
                })?
            } else if is_pump && payload.starts_with(&PUMP_CHUNK_MAGIC) {
                let Some(pump_bytes) = skip_unreadable(
                    ChunkData::upgrade_pump_chunk_bytes(&payload, chunk_pos)
                        .map_err(ChunkReadingError::ParsingError),
                    chunk_pos,
                )?
                else {
                    return Ok(None);
                };
                pump_bytes
            } else {
                // The mods register their attachment types after this upgrade, so the chunk
                // would lose its attachments.
                if crate::attachments::bytes_hold_attachments(&payload) {
                    warn!(
                        "Chunk {}, {} stays as it is stored: it holds attachments of mods",
                        chunk_pos.x, chunk_pos.y
                    );
                    return Ok(None);
                }
                let Some(chunk) = skip_unreadable(
                    ChunkData::from_bytes_to_rewrite(&payload, chunk_pos)
                        .map_err(ChunkReadingError::ParsingError),
                    chunk_pos,
                )?
                else {
                    return Ok(None);
                };
                if is_pump {
                    chunk.internal_to_pump_bytes().map_err(|err| {
                        ChunkWritingError::IoError(std::io::Error::other(err.to_string()))
                    })?
                } else {
                    chunk
                        .internal_to_bytes()
                        .map_err(|err| ChunkWritingError::ChunkSerializingError(err.to_string()))?
                }
            };
            let encoded = R::encode_chunk(out_payload, config)?;
            Ok(Some((index, encoded)))
        })
        .collect::<Result<Vec<_>, ChunkConversionError>>()?;
    let upgraded: Vec<(usize, R::Encoded)> = upgraded.into_iter().flatten().collect();
    let count = upgraded.len();
    for (index, chunk) in upgraded {
        file.stage_chunk(index, chunk);
    }
    if file.has_staged() {
        file.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(count)
}

/// Eagerly upgrades `level.dat` and all terrain and entity chunks across every dimension in
/// `root_folder` to the current data version (matching vanilla `--forceUpgrade`).
pub fn force_upgrade_world(
    root_folder: &Path,
    anvil_config: &AnvilChunkConfig,
) -> Result<ConversionStats, ChunkConversionError> {
    use crate::world_info::{
        WorldInfoError, WorldInfoReader, WorldInfoWriter, anvil::AnvilLevelInfo,
    };

    match AnvilLevelInfo.read_world_info(root_folder) {
        Ok(level_data) => {
            pumpkin_datafix::file_fixes::upgrade_world_layout(
                root_folder,
                level_data.world_version.id,
            )?;
            AnvilLevelInfo
                .write_world_info(&level_data, root_folder)
                .map_err(|err| ChunkConversionError::Io(std::io::Error::other(err.to_string())))?;
        }
        Err(WorldInfoError::InfoNotFound) => {}
        Err(err) => {
            return Err(ChunkConversionError::Io(std::io::Error::other(
                err.to_string(),
            )));
        }
    }

    let mut targets: Vec<(PathBuf, Vector2<i32>, RegionFormat, bool)> = Vec::new();
    for dim_folder in discover_dimension_folders(root_folder) {
        for (subfolder, is_entities) in [("region", false), ("entities", true)] {
            let folder = dim_folder.join(subfolder);
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries {
                let entry = entry?;
                let file_name = entry.file_name();
                if let Some(name_str) = file_name.to_str()
                    && let Some((region, format)) = parse_region_file_name(name_str)
                {
                    targets.push((entry.path(), region, format, is_entities));
                }
            }
        }
    }

    if targets.is_empty() {
        return Ok(ConversionStats::default());
    }

    let counts: Result<Vec<usize>, ChunkConversionError> = targets
        .into_par_iter()
        .map(|(path, region, format, is_entities)| match format {
            RegionFormat::Anvil => force_upgrade_region_file::<AnvilRegion>(
                &path,
                region,
                anvil_config,
                is_entities,
                false,
            ),
            RegionFormat::Linear => {
                force_upgrade_region_file::<LinearV2File>(&path, region, &(), is_entities, false)
            }
            RegionFormat::Pump => {
                force_upgrade_region_file::<PumpFile>(&path, region, &(), is_entities, true)
            }
        })
        .collect();
    let counts = counts?;

    Ok(ConversionStats {
        regions_converted: counts.iter().filter(|&&c| c > 0).count(),
        chunks_converted: counts.into_iter().sum(),
    })
}

/// Converts all region files in `folder` (such as a dimension's `region/` or `entities/` folder)
/// that are in another format into `target`, and upgrades legacy `.pump` chunks when targeting
/// `Pump`.
pub fn convert_folder(
    folder: &Path,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<ConversionStats, ChunkConversionError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ConversionStats::default());
        }
        Err(err) => return Err(ChunkConversionError::Io(err)),
    };

    let target_format = RegionFormat::from_config(target);
    let mut to_convert: Vec<(PathBuf, Vector2<i32>, RegionFormat)> = Vec::new();
    let mut to_upgrade: Vec<(PathBuf, Vector2<i32>)> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if let Some((region, format)) = parse_region_file_name(name_str) {
            if format != target_format {
                to_convert.push((entry.path(), region, format));
            } else if format == RegionFormat::Pump {
                to_upgrade.push((entry.path(), region));
            }
        }
    }

    let mut total = ConversionStats::default();

    if !to_convert.is_empty() {
        let results: Result<Vec<usize>, ChunkConversionError> = to_convert
            .into_par_iter()
            .map(|(path, region, src_format)| {
                convert_region(&path, src_format, region, target, remove_source)
            })
            .collect();
        let counts = results?;
        total.add(ConversionStats {
            regions_converted: counts.len(),
            chunks_converted: counts.into_iter().sum(),
        });
    }

    if !to_upgrade.is_empty() {
        let results: Result<Vec<usize>, ChunkConversionError> = to_upgrade
            .into_par_iter()
            .map(|(path, region)| upgrade_pump_region(&path, region))
            .collect();
        let counts = results?;
        total.add(ConversionStats {
            regions_converted: counts.iter().filter(|&&c| c > 0).count(),
            chunks_converted: counts.into_iter().sum(),
        });
    }

    Ok(total)
}

/// Discovers all dimension folders under `root_folder` (both 26.2 `dimensions/<ns>/<name>` and
/// legacy root/`DIM-1`/`DIM1`) and converts their `region/` and `entities/` directories to
/// `target`.
pub fn convert_world(
    root_folder: &Path,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<ConversionStats, ChunkConversionError> {
    let mut total = ConversionStats::default();
    for dim_folder in discover_dimension_folders(root_folder) {
        for subfolder in ["region", "entities"] {
            let folder = dim_folder.join(subfolder);
            if folder.is_dir() {
                total.add(convert_folder(&folder, target, remove_source)?);
            }
        }
    }
    Ok(total)
}

/// Parses a format name (`"pump"`, `"anvil"`, `"mca"`, `"linear"`) into a [`ChunkConfig`].
#[must_use]
pub fn parse_chunk_config(format: &str, anvil_default: AnvilChunkConfig) -> Option<ChunkConfig> {
    match format.trim().to_ascii_lowercase().as_str() {
        "pump" | ".pump" => Some(ChunkConfig::Pump),
        "anvil" | "mca" | ".mca" => Some(ChunkConfig::Anvil(anvil_default)),
        "linear" | ".linear" => Some(ChunkConfig::Linear),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::format::anvil::REGION_SIZE;
    use bytes::Bytes;
    use tempfile::TempDir;

    #[test]
    fn converts_regions_across_anvil_linear_and_pump() {
        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let coords = Vector2::new(1, -2);

        let mca_path = region_dir.join(AnvilRegion::file_name(coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, coords).unwrap();
        let payload_a = Bytes::from(vec![0xAA; 512]);
        let payload_b = Bytes::from(vec![0xBB; 1024]);
        anvil.stage_chunk(
            0,
            AnvilRegion::encode_chunk(payload_a.clone(), &anvil_cfg).unwrap(),
        );
        anvil.stage_chunk(
            511,
            AnvilRegion::encode_chunk(payload_b.clone(), &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        // Anvil -> Pump
        let stats = convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!mca_path.exists());
        let pump_path = region_dir.join(PumpFile::file_name(coords));
        assert!(pump_path.exists());

        let pump = PumpFile::open(&pump_path, coords).unwrap();
        assert_eq!(
            PumpFile::decode_chunk(pump.read_chunk(0).unwrap().unwrap()).unwrap(),
            payload_a
        );
        assert_eq!(
            PumpFile::decode_chunk(pump.read_chunk(511).unwrap().unwrap()).unwrap(),
            payload_b
        );
        drop(pump);

        // Pump -> Linear
        let stats = convert_folder(&region_dir, &ChunkConfig::Linear, true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!pump_path.exists());
        let linear_path = region_dir.join(LinearV2File::file_name(coords));
        assert!(linear_path.exists());

        // Linear -> Anvil
        let stats = convert_folder(&region_dir, &ChunkConfig::Anvil(anvil_cfg), true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!linear_path.exists());
        assert!(mca_path.exists());

        let reopened = AnvilRegion::open(&mca_path, coords).unwrap();
        assert_eq!(
            AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap(),
            payload_a
        );
        assert_eq!(
            AnvilRegion::decode_chunk(reopened.read_chunk(511).unwrap().unwrap()).unwrap(),
            payload_b
        );
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn transcodes_chunk_data_between_nbt_and_pump_binary() {
        use crate::{
            chunk::{
                ChunkHeightmaps, ChunkLight, ChunkSections,
                format::anvil::SingleChunkDataSerializer,
            },
            tick::scheduler::ChunkTickScheduler,
        };
        use pumpkin_data::{Block, chunk::ChunkStatus};
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
        use rustc_hash::FxHashMap;
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, AtomicU32, AtomicU64},
        };

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);
        let chunk_pos = Vector2::new(3, 5);
        let chunk_index = 5 * REGION_SIZE + 3;

        let sections = ChunkSections::new(24, -64);
        sections.set_block_absolute_y(2, -60, 4, Block::DIAMOND_ORE.default_state.id);
        sections.set_block_absolute_y(7, 64, 9, Block::OAK_LOG.default_state.id);

        let chunk = ChunkData {
            section: sections,
            heightmap: Mutex::new(ChunkHeightmaps::default()),
            x: chunk_pos.x,
            z: chunk_pos.y,
            block_ticks: ChunkTickScheduler::default(),
            fluid_ticks: ChunkTickScheduler::default(),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: Mutex::new(FxHashMap::default()),
            light_engine: Mutex::new(ChunkLight::default()),
            light_populated: AtomicBool::new(true),
            status: ChunkStatus::Full,
            dirty: AtomicBool::new(false),
            blending_data: None,
            inhabited_time: AtomicU64::new(12345),
            custom_data: Mutex::new(NbtCompound::default()),
            attachments: crate::attachments::Attachments::default(),
            structures: NbtCompound::default(),
            post_processing: Mutex::default(),
            sky_light_height_cache: AtomicU32::new(0),
            preserved_tags: Mutex::new(NbtCompound::default()),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        };
        chunk.set_custom_data("test_ns", "flag", NbtTag::Int(99));
        // A root tag Pumpkin does not model, like vanilla's `carving_mask`.
        let carving_mask = NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice());
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put("carving_mask", carving_mask.clone());

        let mca_path = region_dir.join(AnvilRegion::file_name(region_coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        let nbt_bytes = AnvilRegion::serialize_chunk(&chunk).unwrap();
        assert_eq!(nbt_bytes[0], 0x0A);
        anvil.stage_chunk(
            chunk_index,
            AnvilRegion::encode_chunk(nbt_bytes, &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        // Convert Anvil (.mca with Java NBT) -> Pump (.pump with PCHK binary)
        convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap();
        let pump_path = region_dir.join(PumpFile::file_name(region_coords));
        let pump = PumpFile::open(&pump_path, region_coords).unwrap();
        let pump_decoded =
            PumpFile::decode_chunk(pump.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert!(pump_decoded.starts_with(&PUMP_CHUNK_MAGIC));
        let parsed_pump = ChunkData::from_bytes(&pump_decoded, chunk_pos).unwrap();
        assert_eq!(
            parsed_pump.section.get_block_absolute_y(2, -60, 4),
            Some(Block::DIAMOND_ORE.default_state.id)
        );
        assert_eq!(
            parsed_pump.section.get_block_absolute_y(7, 64, 9),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed_pump.get_custom_data("test_ns", "flag"),
            Some(NbtTag::Int(99))
        );
        assert_eq!(
            parsed_pump
                .preserved_tags
                .lock()
                .unwrap()
                .get("carving_mask"),
            Some(&carving_mask)
        );
        drop(pump);

        // Convert Pump (.pump with PCHK binary) -> Anvil (.mca with Java NBT)
        convert_folder(&region_dir, &ChunkConfig::Anvil(anvil_cfg), true).unwrap();
        let anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        let anvil_decoded =
            AnvilRegion::decode_chunk(anvil.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert_eq!(anvil_decoded[0], 0x0A);
        let parsed_anvil = ChunkData::from_bytes(&anvil_decoded, chunk_pos).unwrap();
        assert_eq!(
            parsed_anvil.section.get_block_absolute_y(2, -60, 4),
            Some(Block::DIAMOND_ORE.default_state.id)
        );
        assert_eq!(
            parsed_anvil.section.get_block_absolute_y(7, 64, 9),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed_anvil.get_custom_data("test_ns", "flag"),
            Some(NbtTag::Int(99))
        );
        let mut cursor = std::io::Cursor::new(anvil_decoded.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
        assert_eq!(root.get("carving_mask"), Some(&carving_mask));
    }

    #[test]
    fn convert_to_pump_rejects_unsupported_chunk_version_and_keeps_source() {
        use crate::world_info::MINIMUM_SUPPORTED_WORLD_DATA_VERSION;
        use pumpkin_nbt::compound::NbtCompound;

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);

        let mut root = NbtCompound::new();
        root.put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        root.put_int("xPos", 0);
        root.put_int("zPos", 0);
        let old_chunk_bytes = pumpkin_nbt::Nbt::new(String::new(), root).write().unwrap();

        let mca_path = region_dir.join(AnvilRegion::file_name(region_coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        anvil.stage_chunk(
            0,
            AnvilRegion::encode_chunk(old_chunk_bytes, &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        let err = convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap_err();
        assert!(matches!(
            err,
            ChunkConversionError::Read(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));
        assert!(mca_path.exists());
    }

    #[test]
    fn upgrades_legacy_pchk_v2_chunks_to_v4() {
        use crate::chunk::{
            format::anvil::WORLD_DATA_VERSION,
            palette::{BiomePalette, BlockPalette},
        };
        use bytes::BufMut;
        use pumpkin_data::{Block, biome::Biome, fluid::Fluid};

        let dir = TempDir::new().unwrap();
        let region_dir = dir
            .path()
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);
        let chunk_pos = Vector2::new(1, 2);
        let chunk_index = 2 * REGION_SIZE + 1;

        let mut legacy_payload = Vec::new();
        legacy_payload.extend_from_slice(&PUMP_CHUNK_MAGIC);
        legacy_payload.put_u8(2); // PCHK v2
        legacy_payload.put_i32(WORLD_DATA_VERSION);
        legacy_payload.put_i32(chunk_pos.x);
        legacy_payload.put_i32(chunk_pos.y);
        legacy_payload.put_i32(-64);
        legacy_payload.put_u8(9); // Full
        legacy_payload.put_u8(1); // LIGHT_CORRECT
        legacy_payload.put_u64(42);
        legacy_payload.put_u16(1); // 1 section
        let mut blocks = BlockPalette::default();
        blocks.set(3, 4, 5, Block::OAK_LOG.default_state.id);
        blocks.write_pump_binary(&mut legacy_payload);
        let biomes = BiomePalette::Homogeneous(Biome::DESERT.id);
        biomes.write_pump_binary(&mut legacy_payload);
        legacy_payload.put_u8(1 << 3); // uniform sky light
        legacy_payload.put_u8(15);
        // 1 block tick
        legacy_payload.put_u32(1);
        legacy_payload.put_i32(19);
        legacy_payload.put_i32(-60);
        legacy_payload.put_i32(37);
        legacy_payload.put_u8(10);
        legacy_payload.put_i8(0);
        legacy_payload.put_u16(Block::REDSTONE_TORCH.id.as_u16());
        // 1 fluid tick
        legacy_payload.put_u32(1);
        legacy_payload.put_i32(18);
        legacy_payload.put_i32(-60);
        legacy_payload.put_i32(36);
        legacy_payload.put_u8(5);
        legacy_payload.put_i8(0);
        legacy_payload.put_u16(Fluid::WATER.id);
        // 0 block entities
        legacy_payload.put_u32(0);

        let pump_path = region_dir.join(PumpFile::file_name(region_coords));
        let mut pump = PumpFile::open(&pump_path, region_coords).unwrap();
        pump.stage_chunk(
            chunk_index,
            PumpFile::encode_chunk(legacy_payload.into(), &()).unwrap(),
        );
        pump.flush(true).unwrap();
        drop(pump);

        let stats = upgrade_pump_world(dir.path()).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 1);

        let reopened = PumpFile::open(&pump_path, region_coords).unwrap();
        let upgraded_raw =
            PumpFile::decode_chunk(reopened.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert_eq!(&upgraded_raw[..4], &PUMP_CHUNK_MAGIC);
        assert_eq!(upgraded_raw[4], PUMP_CHUNK_VERSION);

        let parsed = ChunkData::internal_from_pump_bytes(&upgraded_raw, chunk_pos).unwrap();
        assert_eq!(
            parsed.section.get_block_absolute_y(3, -60, 5),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(Biome::DESERT.id)
        );
        assert_eq!(parsed.block_ticks.to_vec().len(), 1);
        assert_eq!(parsed.fluid_ticks.to_vec().len(), 1);
        drop(reopened);

        // Second run is a no-op.
        let second = upgrade_pump_world(dir.path()).unwrap();
        assert_eq!(second, ConversionStats::default());
    }

    /// A pump version 2 chunk with one section of the block state `state`.
    fn legacy_pump_chunk(data_version: i32, pos: Vector2<i32>, state: u16) -> Bytes {
        use bytes::BufMut;

        let mut out = PUMP_CHUNK_MAGIC.to_vec();
        out.put_u8(2);
        out.put_i32(data_version);
        out.put_i32(pos.x);
        out.put_i32(pos.y);
        out.put_i32(-64);
        out.put_u8(9); // Full status.
        out.put_u8(0); // No light, heightmaps or custom data.
        out.put_u64(0);
        out.put_u16(1);
        out.put_u8(0); // One block state.
        out.put_u16(state);
        out.put_u8(0); // One biome.
        out.put_u8(0);
        out.put_u8(0); // No section light.
        out.put_u32(0); // No block ticks, fluid ticks and block entities.
        out.put_u32(0);
        out.put_u32(0);
        out.into()
    }

    #[test]
    fn the_startup_upgrade_renumbers_26_3_chunks_and_keeps_those_it_cannot_read() {
        use pumpkin_data::Block;

        /// The ids of 26.3: stone bricks, and the first state of a mod block.
        const STONE_BRICKS: u16 = 9488;
        const FIRST_MOD_STATE: u16 = 35_723;

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region = Vector2::new(0, 0);
        let chunk_pos = |index: usize| Vector2::new(index as i32, 0);
        let payloads = [
            legacy_pump_chunk(5023, chunk_pos(0), STONE_BRICKS),
            legacy_pump_chunk(5023, chunk_pos(1), FIRST_MOD_STATE),
            legacy_pump_chunk(5022, chunk_pos(2), STONE_BRICKS),
        ];
        let path = region_dir.join(PumpFile::file_name(region));
        let mut file = PumpFile::open(&path, region).unwrap();
        for (index, payload) in payloads.iter().enumerate() {
            file.stage_chunk(index, PumpFile::encode_chunk(payload.clone(), &()).unwrap());
        }
        file.flush(true).unwrap();
        drop(file);

        for upgrade in [
            upgrade_pump_world(dir.path()).unwrap(),
            force_upgrade_world(dir.path(), &AnvilChunkConfig::default()).unwrap(),
        ] {
            assert_eq!(upgrade.chunks_converted, 1);
            let file = PumpFile::open(&path, region).unwrap();
            let stored = |index: usize| {
                PumpFile::decode_chunk(file.read_chunk(index).unwrap().unwrap()).unwrap()
            };
            assert_eq!(stored(0)[4], PUMP_CHUNK_VERSION);
            let chunk = ChunkData::internal_from_pump_bytes(&stored(0), chunk_pos(0)).unwrap();
            assert_eq!(
                chunk.section.get_block_absolute_y(0, -64, 0),
                Some(Block::STONE_BRICKS.default_state.id)
            );
            assert_eq!(stored(1), payloads[1]);
            assert_eq!(stored(2), payloads[2]);
        }
    }

    #[test]
    fn a_forced_upgrade_keeps_a_chunk_with_an_unregistered_mod_block() {
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

        let chunk_with = |x: i32, block: &str| {
            let mut entry = NbtCompound::new();
            entry.put_string("id", block.to_string());
            let mut block_states = NbtCompound::new();
            block_states.put_list("palette", vec![NbtTag::Compound(entry)]);
            let mut section = NbtCompound::new();
            section.put_byte("Y", 0);
            section.put_compound("block_states", block_states);
            let mut root = NbtCompound::new();
            root.put_int("DataVersion", 5023);
            root.put_int("xPos", x);
            root.put_int("zPos", 0);
            root.put_int("yPos", 0);
            root.put_string("Status", "minecraft:full".to_string());
            root.put_list("sections", vec![NbtTag::Compound(section)]);
            pumpkin_nbt::Nbt::new(String::new(), root).write().unwrap()
        };
        let payloads = [
            chunk_with(0, "minecraft:stone"),
            chunk_with(1, "test:not_registered"),
        ];

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region = Vector2::new(0, 0);
        let config = AnvilChunkConfig::default();
        let path = region_dir.join(AnvilRegion::file_name(region));
        let mut file = AnvilRegion::open(&path, region).unwrap();
        for (index, payload) in payloads.iter().enumerate() {
            file.stage_chunk(
                index,
                AnvilRegion::encode_chunk(payload.clone(), &config).unwrap(),
            );
        }
        file.flush(true).unwrap();
        drop(file);

        let stats = force_upgrade_world(dir.path(), &config).unwrap();
        assert_eq!(stats.chunks_converted, 1);
        let file = AnvilRegion::open(&path, region).unwrap();
        let stored = |index: usize| {
            AnvilRegion::decode_chunk(file.read_chunk(index).unwrap().unwrap()).unwrap()
        };
        assert_ne!(stored(0), payloads[0]);
        assert_eq!(stored(1), payloads[1]);
    }
}
