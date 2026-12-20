//! Operator commands keep deployment credentials and engine selection local.
use super::*;
#[derive(Subcommand)]
pub enum HostCommand {
    /// Inspect capacity and installed engines without starting a workload
    Probe {
        #[arg(long, default_value = "ic-runner:local")]
        image: String,
    },
    /// Enroll a local engine into an existing runner file
    Register {
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value = "auto")]
        engine: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "ic-runner:local")]
        image: String,
        #[command(flatten)]
        limits: LimitArgs,
    },
    /// Run the outbound agent until stopped, or drain its journals
    Serve {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        drain: bool,
        #[arg(long)]
        check: bool,
    },
    /// Inspect a provisioned host via a trusted SSH config alias
    SshProbe { alias: String },
}
impl HostCommand {
    pub fn execute(&self, origin: Option<&str>) -> Result<()> {
        match self {
            Self::Probe { image } => probe(image),
            Self::Serve { file, drain, check } => run(file, origin, *check, *drain),
            Self::Register {
                file,
                engine,
                name,
                image,
                limits,
            } => {
                ensure!(
                    matches!(
                        engine.as_str(),
                        "auto"
                            | "apple"
                            | "docker"
                            | "podman"
                            | "nerdctl"
                            | "kata"
                            | "firecracker"
                            | "gvisor"
                    ),
                    "expected local engine"
                );
                add(
                    file,
                    engine,
                    name,
                    None,
                    Some(image),
                    limits,
                    (None, false, false),
                )
            }
            Self::SshProbe { alias } => {
                ensure!(
                    valid_label(alias) && !alias.starts_with('-'),
                    "invalid SSH alias"
                );
                let status = local::command("ssh")
                    .args([
                        "-n",
                        "-T",
                        "-oBatchMode=yes",
                        "-oStrictHostKeyChecking=yes",
                        "-oForwardAgent=no",
                        "-oClearAllForwardings=yes",
                        "-oConnectTimeout=10",
                        alias,
                        "ic host probe",
                    ])
                    .status()?;
                ensure!(status.success(), "remote probe failed");
                Ok(())
            }
        }
    }
}
#[derive(clap::ValueEnum, Clone, Copy)]
pub enum ImageOperation {
    Build,
    Update,
    Verify,
    Publish,
}
#[derive(clap::Args)]
pub struct Image {
    #[arg(value_enum)]
    operation: ImageOperation,
    #[arg(long,default_value="docker",value_parser=["docker","podman","apple","nerdctl","kata","firecracker","gvisor"])]
    engine: String,
    #[arg(long, default_value = "ic-runner:local")]
    tag: String,
    /// Require this engine image ID before publishing or verifying
    #[arg(long)]
    expected: Option<String>,
    #[arg(long,default_value="general",value_parser=["general","rust","python","node","android","agent"])]
    profile: String,
}
impl Image {
    pub fn execute(&self) -> Result<()> {
        ensure!(local::valid_tag(&self.tag), "invalid image tag");
        if matches!(
            self.operation,
            ImageOperation::Build | ImageOperation::Update
        ) {
            ensure!(
                self.expected.is_none(),
                "use verify to check an existing image"
            );
            let mut c = local::command(&self.engine);
            c.arg("build");
            if matches!(self.operation, ImageOperation::Update) {
                c.arg("--no-cache");
            }
            // Use only the embedded recipe. Never send the operator's working tree.
            let mut child = c
                .args([
                    "--build-arg",
                    &format!("IC_PROFILE={}", self.profile),
                    "-t",
                    &self.tag,
                    "-",
                ])
                .stdin(Stdio::piped())
                .spawn()?;
            let written = child
                .stdin
                .take()
                .unwrap()
                .write_all(include_bytes!("../../bridge/Dockerfile"));
            let status = child.wait()?;
            written?;
            ensure!(status.success(), "image build failed");
        }
        let (id, arch) = local::inspect(&self.engine, &self.tag)?;
        ensure!(
            self.expected.as_ref().is_none_or(|v| v == &id),
            "unexpected image ID"
        );
        println!(
            "{}",
            json!({"image":self.tag,"id":id,"arch":arch,"engine":self.engine})
        );
        if matches!(self.operation, ImageOperation::Publish) {
            ensure!(
                self.expected.is_some()
                    && self
                        .tag
                        .split_once('/')
                        .is_some_and(|(host, _)| host.contains('.') || host.contains(':')),
                "publish requires --expected and explicit registry"
            );
            ensure!(
                local::command(&self.engine)
                    .args(["push", &self.tag])
                    .status()?
                    .success(),
                "image push failed"
            );
        }
        Ok(())
    }
}
