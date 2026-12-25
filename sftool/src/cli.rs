use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use sftool_lib::{AfterOperation, BeforeOperation, ChipType};
use strum::{Display, EnumString};

use crate::config::SfToolConfig;

/// CLI arguments merged with the config file, CLI values taking precedence.
///
/// Named fields instead of a tuple: `compat`, `quiet` and `no_burn_info` are
/// all bools, and a positional tuple made it far too easy to swap them.
#[derive(Debug, Clone)]
pub struct MergedConfig {
    pub chip: ChipType,
    pub memory: String,
    pub port: String,
    pub baud: u32,
    pub before: BeforeOperation,
    pub after: AfterOperation,
    pub connect_attempts: i8,
    pub compat: bool,
    pub quiet: bool,
    pub stub_path: Option<String>,
    pub no_burn_info: bool,
}

#[derive(EnumString, Display, Debug, Clone, ValueEnum)]
pub enum Memory {
    #[clap(name = "nor")]
    Nor,
    // `type1` is accepted as an alias: SiFli-SDK derives the memory from
    // `JLINK_DEVICE` (e.g. `SF32LB58X_TYPE1`), which yields a bare `type1`
    // for NOR Type1 boards.
    #[clap(name = "nor_type1", alias = "type1")]
    NorType1,
    #[clap(name = "nand")]
    Nand,
    #[clap(name = "nand_type1")]
    NandType1,
    #[clap(name = "nand_nobbm_type1")]
    NandNobbmType1,
    #[clap(name = "sd")]
    Sd,
    #[clap(name = "sd_type1")]
    SdType1,
}

#[derive(Parser, Debug)]
#[command(author, version, about = "sftool CLI", long_about = None)]
pub struct Cli {
    /// Target chip type
    #[arg(short = 'c', long = "chip", value_enum)]
    pub chip: Option<ChipType>,

    /// Memory type (default: nor)
    #[arg(short = 'm', long = "memory", value_enum, ignore_case = true)]
    pub memory: Option<Memory>,

    /// Serial port device
    #[arg(short = 'p', long = "port")]
    pub port: Option<String>,

    /// Serial port baud rate used when flashing/reading (default: 1000000)
    #[arg(short = 'b', long = "baud")]
    pub baud: Option<u32>,

    /// What to do before connecting to the chip (default: default_reset)
    #[arg(long = "before", value_enum)]
    pub before: Option<BeforeOperation>,

    /// What to do after siflitool is finished (default: soft_reset)
    #[arg(long = "after", value_enum)]
    pub after: Option<AfterOperation>,

    /// Number of attempts to connect, negative or 0 for infinite (default: 3)
    #[arg(long = "connect-attempts")]
    pub connect_attempts: Option<i8>,

    /// Enable compatibility mode (default: false)
    #[arg(long = "compat")]
    pub compat: Option<bool>,

    /// Skip the `burn_info` handshake and use the legacy write flow.
    ///
    /// Needed for RAM patches built without `burn_info` support (for example
    /// a patch rebuilt for a Flash that is missing from the stock table).
    /// Without this flag the probe still falls back automatically, but each
    /// write pays a probe timeout first.
    #[arg(long = "no-burn-info")]
    pub no_burn_info: bool,

    /// External stub file path (overrides embedded stub)
    #[arg(long = "stub")]
    pub stub: Option<String>,

    /// Stub config JSON to apply to the stub before operations
    #[arg(
        long = "stub-config",
        global = true,
        id = "--stub-config",
        value_name = "JSON"
    )]
    pub stub_config_json: Option<String>,

    /// Suppress progress bar output (default: false)
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum Commands {
    /// Execute a command from a JSON configuration file
    #[command(name = "config")]
    Config(ConfigCommand),

    /// Write a binary blob to flash
    #[command(name = "write_flash")]
    WriteFlash(WriteFlash),

    /// Read a binary blob from flash
    #[command(name = "read_flash")]
    ReadFlash(ReadFlash),

    /// Erase the entire flash
    #[command(name = "erase_flash")]
    EraseFlash(EraseFlash),

    /// Erase a region of the flash
    #[command(name = "erase_region")]
    EraseRegion(EraseRegion),

    /// Manage stub config in AXF/ELF driver files
    #[command(name = "stub")]
    Stub(StubCommand),
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Execute a command from a JSON configuration file")]
pub struct ConfigCommand {
    /// JSON configuration file path
    #[arg(required = true, value_name = "FILE")]
    pub path: String,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Write a binary blob to flash")]
pub struct WriteFlash {
    /// Verify just-written data on flash (mostly superfluous, data is read back during flashing)
    #[arg(long = "verify", default_value = "true")]
    pub verify: bool,

    /// Disable data compression during transfer
    #[arg(short = 'u', long = "no-compress")]
    pub no_compress: bool,

    /// Erase all regions of flash (not just write areas) before programming
    #[arg(short = 'e', long = "erase-all")]
    pub erase_all: bool,

    /// Binary file (format: <filename@address>, if file format includes address info, @address is optional)
    #[arg(required = true)]
    pub files: Vec<String>,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Read a binary blob from flash")]
pub struct ReadFlash {
    /// Binary file (format: <filename@address:size>)
    #[arg(required = true)]
    pub files: Vec<String>,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Erase flash")]
pub struct EraseFlash {
    /// Erase flash
    #[arg(required = true)]
    pub address: String,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Erase a region of the flash")]
pub struct EraseRegion {
    /// Erase region (format: <address:size>)
    #[arg(required = true)]
    pub region: Vec<String>,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Manage stub config in AXF/ELF driver files")]
pub struct StubCommand {
    #[command(subcommand)]
    pub action: StubAction,
}

#[derive(Subcommand, Debug, Clone)]
pub enum StubAction {
    /// Write stub config into AXF/ELF driver files
    #[command(name = "write")]
    Write(StubWrite),

    /// Clear stub config in AXF/ELF driver files
    #[command(name = "clear")]
    Clear(StubClear),

    /// Read stub config from AXF/ELF driver files
    #[command(name = "read")]
    Read(StubRead),
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Write stub config into AXF/ELF driver files")]
pub struct StubWrite {
    /// Target driver files
    #[arg(required = true)]
    pub files: Vec<String>,

    // Clap uses the global argument ID in the missing-argument error.
    #[arg(from_global, id = "--stub-config")]
    pub stub_config: String,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Clear stub config in AXF/ELF driver files")]
pub struct StubClear {
    /// Target driver files
    #[arg(required = true)]
    pub files: Vec<String>,
}

#[derive(Parser, Debug, Clone)]
#[command(about = "Read stub config from AXF/ELF driver files")]
pub struct StubRead {
    /// Target driver files
    #[arg(required = true)]
    pub files: Vec<String>,

    /// Optional output JSON file (single input only)
    #[arg(long = "output")]
    pub output: Option<String>,
}

/// Convert Memory enum to string
fn memory_to_string(memory: &Memory) -> String {
    match memory {
        Memory::Nor => "nor".to_string(),
        Memory::NorType1 => "nor_type1".to_string(),
        Memory::Nand => "nand".to_string(),
        Memory::NandType1 => "nand_type1".to_string(),
        Memory::NandNobbmType1 => "nand_nobbm_type1".to_string(),
        Memory::Sd => "sd".to_string(),
        Memory::SdType1 => "sd_type1".to_string(),
    }
}

fn normalize_memory(memory: &str) -> Result<String> {
    let normalized = memory.to_ascii_lowercase();
    match normalized.as_str() {
        // SiFli-SDK emits a bare `TYPE1` for NOR Type1 boards (`SF32LB58X_TYPE1`).
        "type1" => Ok("nor_type1".to_string()),
        "nor" | "nor_type1" | "nand" | "nand_type1" | "nand_nobbm_type1" | "sd" | "sd_type1" => {
            Ok(normalized)
        }
        _ => bail!(
            "Invalid memory type '{}'. Must be one of: nor, nor_type1 (alias: type1), nand, nand_type1, nand_nobbm_type1, sd, sd_type1",
            memory
        ),
    }
}

/// Merge CLI arguments with configuration file, CLI args take precedence
pub fn merge_config(args: &Cli, config: Option<SfToolConfig>) -> Result<MergedConfig> {
    // 使用配置文件或默认配置
    let base_config = config.unwrap_or_else(SfToolConfig::with_defaults);

    let chip = match &args.chip {
        Some(c) => c.clone(),
        None => base_config
            .parse_chip_type()
            .map_err(|e| anyhow!("Invalid chip type in config: {}", e))?,
    };

    let memory_raw = args
        .memory
        .as_ref()
        .map(memory_to_string)
        .unwrap_or_else(|| base_config.memory.clone());
    let memory = normalize_memory(&memory_raw)?;

    let port = args
        .port
        .clone()
        .unwrap_or_else(|| base_config.port.clone());
    let baud = args.baud.unwrap_or(base_config.baud);

    let before = match &args.before {
        Some(b) => b.clone(),
        None => base_config
            .parse_before()
            .map_err(|e| anyhow!("Invalid before operation in config: {}", e))?,
    };

    let after = match &args.after {
        Some(a) => a.clone(),
        None => base_config
            .parse_after()
            .map_err(|e| anyhow!("Invalid after operation in config: {}", e))?,
    };

    let connect_attempts = args
        .connect_attempts
        .unwrap_or(base_config.connect_attempts);
    let compat = args.compat.unwrap_or(base_config.compat);
    let quiet = args.quiet || base_config.quiet;
    let stub_path = args.stub.clone().or_else(|| base_config.stub_path.clone());
    let no_burn_info = args.no_burn_info || base_config.no_burn_info;
    // 验证必需字段
    if port.is_empty() {
        bail!("Port must be specified either via --port or in config file");
    }

    Ok(MergedConfig {
        chip,
        memory,
        port,
        baud,
        before,
        after,
        connect_attempts,
        compat,
        quiet,
        stub_path,
        no_burn_info,
    })
}

/// Determine which command to execute from CLI args or config file
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum CommandSource {
    Cli(Commands),
    Config(SfToolConfig),
}

pub fn get_command_source(args: &Cli, config: Option<SfToolConfig>) -> Result<CommandSource> {
    match &args.command {
        Some(Commands::Config(_)) => config
            .map(CommandSource::Config)
            .ok_or_else(|| anyhow!("Config command requires a configuration file")),
        Some(cmd) => Ok(CommandSource::Cli(cmd.clone())),
        None => bail!("No command specified. Use a subcommand or `config <file>`."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_write_requires_the_global_stub_config_in_either_position() {
        for command in [
            "sftool stub write --stub-config cfg.json stub.bin",
            "sftool --stub-config cfg.json stub write stub.bin",
        ] {
            let cli = Cli::try_parse_from(command.split_whitespace()).unwrap();
            let Some(Commands::Stub(StubCommand {
                action: StubAction::Write(write),
            })) = cli.command
            else {
                panic!("expected stub write");
            };
            assert_eq!(write.stub_config, "cfg.json");
        }
        let error = Cli::try_parse_from(["sftool", "stub", "write", "stub.bin"]).unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
        assert!(error.to_string().contains("--stub-config"));
    }

    #[test]
    fn cli_accepts_bare_type1_as_nor_type1() {
        for raw in ["type1", "TYPE1", "nor_type1", "NOR_TYPE1"] {
            let cli = Cli::try_parse_from([
                "sftool",
                "-c",
                "SF32LB58",
                "-m",
                raw,
                "write_flash",
                "a.bin@0x0",
            ])
            .unwrap_or_else(|e| panic!("-m {raw} rejected: {e}"));
            let memory = cli.memory.expect("memory parsed");
            assert_eq!(memory_to_string(&memory), "nor_type1", "-m {raw}");
        }
    }

    #[test]
    fn config_memory_type1_normalizes_to_nor_type1() {
        assert_eq!(normalize_memory("TYPE1").unwrap(), "nor_type1");
        assert_eq!(normalize_memory("type1").unwrap(), "nor_type1");
        assert_eq!(normalize_memory("NAND").unwrap(), "nand");
        assert!(normalize_memory("foo").is_err());
    }
}
