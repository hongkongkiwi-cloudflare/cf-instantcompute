//! Native cloud, AWS/GCP ephemeral compute, and PandaCode-parity provider drivers.
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderFamily {
    Gcp,
    Aws,
    CloudVm,
    Sandbox,
    Local,
}

impl ProviderFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gcp => "gcp",
            Self::Aws => "aws",
            Self::CloudVm => "cloud-vm",
            Self::Sandbox => "sandbox",
            Self::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CloudProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub family: ProviderFamily,
    pub mode: &'static str,
    pub platforms: &'static str,
    pub env_keys: &'static [&'static str],
    pub cli_bin: Option<&'static str>,
    pub default_region: &'static str,
    pub default_machine: &'static str,
    pub default_image: &'static str,
    pub supports_spot: bool,
    pub supports_gpu: bool,
    pub pandacode_parity: bool,
}

pub const CLOUD_PROVIDERS: &[CloudProviderSpec] = &[
    // --- Google Cloud & Ephemeral Services ---
    CloudProviderSpec {
        id: "gcloud",
        name: "Google Compute Engine",
        family: ProviderFamily::Gcp,
        mode: "ephemeral-vm/spot",
        platforms: "linux-x64, linux-arm64, windows-x64, gpu",
        env_keys: &["GOOGLE_APPLICATION_CREDENTIALS", "CLOUDSDK_CORE_PROJECT"],
        cli_bin: Some("gcloud"),
        default_region: "us-central1-a",
        default_machine: "e2-standard-4",
        default_image: "ubuntu-2404-lts-amd64",
        supports_spot: true,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "gcp-cloudrun",
        name: "Google Cloud Run Jobs",
        family: ProviderFamily::Gcp,
        mode: "serverless-ephemeral",
        platforms: "linux-x64",
        env_keys: &["GOOGLE_APPLICATION_CREDENTIALS", "CLOUDSDK_CORE_PROJECT"],
        cli_bin: Some("gcloud"),
        default_region: "us-central1",
        default_machine: "4vcpu-8Gi",
        default_image: "ubuntu:24.04",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: false,
    },
    CloudProviderSpec {
        id: "gcp-batch",
        name: "Google Cloud Batch",
        family: ProviderFamily::Gcp,
        mode: "ephemeral-batch/spot",
        platforms: "linux-x64, linux-arm64, gpu",
        env_keys: &["GOOGLE_APPLICATION_CREDENTIALS", "CLOUDSDK_CORE_PROJECT"],
        cli_bin: Some("gcloud"),
        default_region: "us-central1",
        default_machine: "e2-standard-4",
        default_image: "ubuntu:24.04",
        supports_spot: true,
        supports_gpu: true,
        pandacode_parity: false,
    },
    CloudProviderSpec {
        id: "colab",
        name: "Google Colab",
        family: ProviderFamily::Gcp,
        mode: "ephemeral-gpu-tpu",
        platforms: "linux-x64, gpu, tpu",
        env_keys: &["GOOGLE_APPLICATION_CREDENTIALS", "COLAB_AUTH_TOKEN"],
        cli_bin: Some("gcloud"),
        default_region: "global",
        default_machine: "T4",
        default_image: "colab-runtime",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    // --- AWS & Ephemeral Services ---
    CloudProviderSpec {
        id: "aws",
        name: "AWS EC2 & Spot",
        family: ProviderFamily::Aws,
        mode: "ephemeral-vm/spot",
        platforms: "linux-x64, linux-arm64, windows-x64, gpu",
        env_keys: &["AWS_ACCESS_KEY_ID", "AWS_PROFILE", "AWS_SESSION_TOKEN"],
        cli_bin: Some("aws"),
        default_region: "us-east-1",
        default_machine: "c7g.xlarge",
        default_image: "resolve:ssm:/aws/service/canonical/ubuntu/server/24.04/stable/current/arm64/hvm/ebs-gp3/ami-id",
        supports_spot: true,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "aws-fargate",
        name: "AWS ECS Fargate",
        family: ProviderFamily::Aws,
        mode: "serverless-ephemeral/spot",
        platforms: "linux-x64, linux-arm64",
        env_keys: &["AWS_ACCESS_KEY_ID", "AWS_PROFILE", "AWS_SESSION_TOKEN"],
        cli_bin: Some("aws"),
        default_region: "us-east-1",
        default_machine: "2048cpu-4096mem",
        default_image: "public.ecr.aws/ubuntu/ubuntu:24.04",
        supports_spot: true,
        supports_gpu: false,
        pandacode_parity: false,
    },
    CloudProviderSpec {
        id: "aws-codebuild",
        name: "AWS CodeBuild",
        family: ProviderFamily::Aws,
        mode: "ephemeral-ci",
        platforms: "linux-x64, linux-arm64, windows-x64, gpu",
        env_keys: &["AWS_ACCESS_KEY_ID", "AWS_PROFILE", "AWS_SESSION_TOKEN"],
        cli_bin: Some("aws"),
        default_region: "us-east-1",
        default_machine: "BUILD_GENERAL1_MEDIUM",
        default_image: "aws/codebuild/standard:7.0",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: false,
    },
    CloudProviderSpec {
        id: "agentcore",
        name: "AWS Bedrock AgentCore",
        family: ProviderFamily::Aws,
        mode: "ephemeral-sandbox",
        platforms: "linux-x64",
        env_keys: &["AWS_ACCESS_KEY_ID", "AWS_PROFILE", "AWS_SESSION_TOKEN"],
        cli_bin: Some("aws"),
        default_region: "us-east-1",
        default_machine: "agentcore-default",
        default_image: "agentcore-code-interpreter",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    // --- Cloud VMs & GPU Clouds ---
    CloudProviderSpec {
        id: "digitalocean",
        name: "DigitalOcean Droplets",
        family: ProviderFamily::CloudVm,
        mode: "ephemeral-vm",
        platforms: "linux-x64",
        env_keys: &["DIGITALOCEAN_TOKEN", "DO_API_TOKEN"],
        cli_bin: Some("doctl"),
        default_region: "nyc1",
        default_machine: "s-2vcpu-4gb",
        default_image: "ubuntu-24-04-x64",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "vultr",
        name: "Vultr Cloud Compute",
        family: ProviderFamily::CloudVm,
        mode: "ephemeral-vm/bare-metal",
        platforms: "linux-x64, gpu",
        env_keys: &["VULTR_API_KEY"],
        cli_bin: Some("vultr-cli"),
        default_region: "ewr",
        default_machine: "vc2-2c-4gb",
        default_image: "ubuntu-24.04-x64",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "hetzner",
        name: "Hetzner Cloud",
        family: ProviderFamily::CloudVm,
        mode: "ephemeral-vm",
        platforms: "linux-x64, linux-arm64",
        env_keys: &["HCLOUD_TOKEN", "HETZNER_API_TOKEN"],
        cli_bin: Some("hcloud"),
        default_region: "fsn1",
        default_machine: "cpx22",
        default_image: "ubuntu-24.04",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "runpod",
        name: "RunPod GPU Pods",
        family: ProviderFamily::CloudVm,
        mode: "ephemeral-gpu-pod",
        platforms: "linux-x64, gpu",
        env_keys: &["RUNPOD_API_KEY"],
        cli_bin: Some("runpodctl"),
        default_region: "global",
        default_machine: "NVIDIA GeForce RTX 4090",
        default_image: "runpod/pytorch:2.4.0-py3.11-cuda12.4.1-devel-ubuntu22.04",
        supports_spot: true,
        supports_gpu: true,
        pandacode_parity: true,
    },
    // --- Cloud Sandboxes & MicroVMs ---
    CloudProviderSpec {
        id: "cloudflare",
        name: "Cloudflare Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "edge-sandbox",
        platforms: "linux-x64",
        env_keys: &["CLOUDFLARE_API_TOKEN", "CF_SANDBOX_URL"],
        cli_bin: Some("wrangler"),
        default_region: "edge",
        default_machine: "standard-1",
        default_image: "cloudflare/sandbox:latest",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "modal",
        name: "Modal Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "serverless-sandbox",
        platforms: "linux-x64, gpu",
        env_keys: &["MODAL_TOKEN_ID", "MODAL_TOKEN_SECRET"],
        cli_bin: Some("modal"),
        default_region: "us",
        default_machine: "2cpu-4Gi",
        default_image: "debian:12",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "vercel",
        name: "Vercel Sandbox",
        family: ProviderFamily::Sandbox,
        mode: "microvm-sandbox",
        platforms: "linux-x64",
        env_keys: &["VERCEL_TOKEN"],
        cli_bin: Some("vercel"),
        default_region: "iad1",
        default_machine: "4vcpu",
        default_image: "node22",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "codesandbox",
        name: "CodeSandbox MicroVMs",
        family: ProviderFamily::Sandbox,
        mode: "microvm-sandbox",
        platforms: "linux-x64",
        env_keys: &["CSB_API_KEY", "CODESANDBOX_API_KEY"],
        cli_bin: None,
        default_region: "global",
        default_machine: "nano",
        default_image: "default",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "runloop",
        name: "Runloop Devboxes",
        family: ProviderFamily::Sandbox,
        mode: "ephemeral-devbox",
        platforms: "linux-x64",
        env_keys: &["RUNLOOP_API_KEY"],
        cli_bin: None,
        default_region: "us",
        default_machine: "standard",
        default_image: "default",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "blaxel",
        name: "Blaxel Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "serverless-sandbox",
        platforms: "linux-x64",
        env_keys: &["BL_API_KEY", "BLAXEL_API_KEY"],
        cli_bin: Some("bl"),
        default_region: "us-pdx-1",
        default_machine: "4Gi",
        default_image: "blaxel/base-image:latest",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "tensorlake",
        name: "Tensorlake Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "ephemeral-sandbox",
        platforms: "linux-x64, gpu",
        env_keys: &["TENSORLAKE_API_KEY"],
        cli_bin: None,
        default_region: "us",
        default_machine: "standard",
        default_image: "default",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "freestyle",
        name: "Freestyle Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "ephemeral-sandbox",
        platforms: "linux-x64",
        env_keys: &["FREESTYLE_API_KEY"],
        cli_bin: None,
        default_region: "us",
        default_machine: "standard",
        default_image: "default",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "railway",
        name: "Railway Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "ephemeral-container",
        platforms: "linux-x64",
        env_keys: &["RAILWAY_TOKEN"],
        cli_bin: Some("railway"),
        default_region: "us-west1",
        default_machine: "standard",
        default_image: "ubuntu:24.04",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    // --- Existing Built-in Cloud Sandboxes (included for unified status & CLI) ---
    CloudProviderSpec {
        id: "instabox",
        name: "InstaBox Cloud",
        family: ProviderFamily::Sandbox,
        mode: "dedicated/shared",
        platforms: "linux-x64, linux-arm64, macos-arm64, windows-x64, gpu",
        env_keys: &["IB_PRIMARY", "INSTABOX_API_KEY"],
        cli_bin: Some("instabox"),
        default_region: "global",
        default_machine: "instabox-medium",
        default_image: "snapshot",
        supports_spot: false,
        supports_gpu: true,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "boat",
        name: "Boat Compute",
        family: ProviderFamily::Sandbox,
        mode: "dedicated/shared",
        platforms: "linux-x64",
        env_keys: &["BOAT_API_KEY"],
        cli_bin: Some("boat"),
        default_region: "global",
        default_machine: "standard",
        default_image: "snapshot",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "e2b",
        name: "E2B Sandboxes",
        family: ProviderFamily::Sandbox,
        mode: "microvm-sandbox",
        platforms: "linux-x64",
        env_keys: &["E2B_API_KEY"],
        cli_bin: Some("e2b"),
        default_region: "global",
        default_machine: "base",
        default_image: "base",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
    CloudProviderSpec {
        id: "daytona",
        name: "Daytona Workspaces",
        family: ProviderFamily::Sandbox,
        mode: "workspace-sandbox",
        platforms: "linux-x64",
        env_keys: &["DAYTONA_API_KEY"],
        cli_bin: Some("daytona"),
        default_region: "global",
        default_machine: "small",
        default_image: "default",
        supports_spot: false,
        supports_gpu: false,
        pandacode_parity: true,
    },
];

pub fn find_provider(id: &str) -> Option<&'static CloudProviderSpec> {
    CLOUD_PROVIDERS.iter().find(|p| p.id == id)
}

pub fn is_cloud_provider(id: &str) -> bool {
    find_provider(id).is_some()
}

/// Providers that can authenticate via CLI profiles/ADC without requiring `key_env` in runner.json.
pub fn cli_auth_optional(id: &str) -> bool {
    matches!(
        id,
        "gcloud"
            | "gcp-cloudrun"
            | "gcp-batch"
            | "colab"
            | "aws"
            | "aws-fargate"
            | "aws-codebuild"
            | "agentcore"
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderReadiness {
    pub id: String,
    pub name: String,
    pub family: String,
    pub mode: String,
    pub platforms: String,
    pub cli_bin: Option<String>,
    pub cli_installed: bool,
    pub env_configured: bool,
    pub matched_env: Option<String>,
    pub ready: bool,
    pub supports_spot: bool,
    pub supports_gpu: bool,
    pub pandacode_parity: bool,
}

fn bin_exists(bin: &str) -> bool {
    let Some(paths) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file()
    })
}

pub fn check_readiness(spec: &CloudProviderSpec) -> ProviderReadiness {
    let cli_installed = spec.cli_bin.is_some_and(bin_exists);
    let matched_env = spec
        .env_keys
        .iter()
        .find(|k| env::var(k).is_ok_and(|v| !v.trim().is_empty()))
        .map(|s| (*s).to_string());
    let env_configured = matched_env.is_some();
    let ready = if cli_auth_optional(spec.id) {
        cli_installed || env_configured
    } else {
        env_configured
            || (cli_installed && matches!(spec.id, "cloudflare" | "modal" | "vercel" | "railway"))
    };
    ProviderReadiness {
        id: spec.id.into(),
        name: spec.name.into(),
        family: spec.family.as_str().into(),
        mode: spec.mode.into(),
        platforms: spec.platforms.into(),
        cli_bin: spec.cli_bin.map(str::to_string),
        cli_installed,
        env_configured,
        matched_env,
        ready,
        supports_spot: spec.supports_spot,
        supports_gpu: spec.supports_gpu,
        pandacode_parity: spec.pandacode_parity,
    }
}

pub fn all_readiness() -> Vec<ProviderReadiness> {
    CLOUD_PROVIDERS.iter().map(check_readiness).collect()
}

#[derive(Subcommand, Debug)]
pub enum CloudCommand {
    /// List all supported GCP, AWS, Cloud VM, and Sandbox providers (PandaCode parity)
    List {
        /// Optional family filter: gcp, aws, cloud-vm, sandbox
        #[arg(long)]
        family: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Probe local credentials and CLI readiness for one or all cloud providers
    Check {
        /// Optional provider ID (checks all providers if omitted)
        provider: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run a one-shot ephemeral job on GCP, AWS, Cloud VM, or Sandbox providers
    Run {
        /// Provider ID (e.g. gcloud, gcp-cloudrun, gcp-batch, aws, aws-fargate, aws-codebuild, hetzner, modal, cloudflare, runpod)
        provider: String,
        /// Cloud region or zone override
        #[arg(long)]
        region: Option<String>,
        /// Project / cluster / workspace override
        #[arg(long)]
        project: Option<String>,
        /// Machine type / instance size / GPU class override
        #[arg(long)]
        machine_type: Option<String>,
        /// Container or VM image override
        #[arg(long)]
        image: Option<String>,
        /// Request Spot / preemptible capacity when supported
        #[arg(long)]
        spot: bool,
        /// Max execution duration in seconds
        #[arg(long, default_value_t = 1800)]
        timeout_seconds: u64,
        /// Print the exact provisioning & cleanup plan without creating cloud resources
        #[arg(long)]
        dry_run: bool,
        /// Command to execute inside the ephemeral instance
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct EphemeralPlan {
    pub provider: String,
    pub job_name: String,
    pub region: String,
    pub project: Option<String>,
    pub machine_type: String,
    pub image: String,
    pub spot: bool,
    pub timeout_seconds: u64,
    pub provision_cmd: Vec<String>,
    pub cleanup_cmd: Option<Vec<String>>,
    pub notes: String,
}

fn job_slug(provider: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let clean: String = provider
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("ic-{clean}-{ts}")
}

#[allow(clippy::too_many_arguments)]
pub fn build_plan(
    provider: &str,
    region: Option<&str>,
    project: Option<&str>,
    machine_type: Option<&str>,
    image: Option<&str>,
    spot: bool,
    timeout_seconds: u64,
    command: &[String],
) -> Result<EphemeralPlan> {
    let spec = find_provider(provider)
        .with_context(|| format!("unknown cloud provider '{provider}'. Run `ic cloud list` to see all supported providers."))?;
    ensure!(!command.is_empty(), "command cannot be empty");
    let job_name = job_slug(spec.id);
    let region = region.unwrap_or(spec.default_region).to_string();
    let machine_type = machine_type.unwrap_or(spec.default_machine).to_string();
    let image = image.unwrap_or(spec.default_image).to_string();
    let cmd_joined = command.join(" ");
    let project_opt = project.map(str::to_string);

    let (provision_cmd, cleanup_cmd, notes) = match spec.id {
        "gcloud" => {
            let startup = format!("#!/usr/bin/env bash\nset -euo pipefail\n{cmd_joined}\n");
            let mut args = vec![
                "gcloud".into(),
                "compute".into(),
                "instances".into(),
                "create".into(),
                job_name.clone(),
                format!("--zone={region}"),
                format!("--machine-type={machine_type}"),
                format!("--image-family={image}"),
                "--image-project=ubuntu-os-cloud".into(),
                format!("--max-run-duration={timeout_seconds}s"),
                "--instance-termination-action=DELETE".into(),
                format!("--metadata=startup-script={startup}"),
                "--labels=managed-by=instantcompute".into(),
            ];
            if spot {
                args.push("--provisioning-model=SPOT".into());
            }
            if let Some(ref p) = project_opt {
                args.push(format!("--project={p}"));
            }
            let mut cleanup = vec![
                "gcloud".into(),
                "compute".into(),
                "instances".into(),
                "delete".into(),
                job_name.clone(),
                format!("--zone={region}"),
                "--quiet".into(),
            ];
            if let Some(ref p) = project_opt {
                cleanup.push(format!("--project={p}"));
            }
            (
                args,
                Some(cleanup),
                "Creates an auto-deleting ephemeral GCE VM (Spot when --spot is set).".into(),
            )
        }
        "gcp-cloudrun" => {
            let mut args = vec![
                "gcloud".into(),
                "run".into(),
                "jobs".into(),
                "create".into(),
                job_name.clone(),
                format!("--region={region}"),
                format!("--image={image}"),
                format!("--task-timeout={timeout_seconds}s"),
                "--max-retries=0".into(),
                "--execute-now".into(),
                "--wait".into(),
                "--command=/bin/sh".into(),
                format!("--args=-c,{cmd_joined}"),
            ];
            if let Some(ref p) = project_opt {
                args.push(format!("--project={p}"));
            }
            let mut cleanup = vec![
                "gcloud".into(),
                "run".into(),
                "jobs".into(),
                "delete".into(),
                job_name.clone(),
                format!("--region={region}"),
                "--quiet".into(),
            ];
            if let Some(ref p) = project_opt {
                cleanup.push(format!("--project={p}"));
            }
            (
                args,
                Some(cleanup),
                "Executes a serverless ephemeral Cloud Run Job and deletes it after completion."
                    .into(),
            )
        }
        "gcp-batch" => {
            let batch_spec = json!({
                "taskGroups": [{
                    "taskCount": 1,
                    "taskSpec": {
                        "maxRunDuration": format!("{timeout_seconds}s"),
                        "runnables": [{
                            "container": {
                                "imageUri": image,
                                "entrypoint": "/bin/sh",
                                "commands": ["-c", cmd_joined]
                            }
                        }]
                    }
                }],
                "allocationPolicy": {
                    "instances": [{
                        "policy": {
                            "machineType": machine_type,
                            "provisioningModel": if spot { "SPOT" } else { "STANDARD" }
                        }
                    }]
                }
            });
            let mut args = vec![
                "gcloud".into(),
                "batch".into(),
                "jobs".into(),
                "submit".into(),
                job_name.clone(),
                format!("--location={region}"),
                format!("--config={batch_spec}"),
            ];
            if let Some(ref p) = project_opt {
                args.push(format!("--project={p}"));
            }
            (
                args,
                None,
                "Submits an ephemeral Google Cloud Batch job (auto-reclaimed on exit).".into(),
            )
        }
        "aws" => {
            let user_data =
                format!("#!/usr/bin/env bash\nset -euo pipefail\n{cmd_joined}\nshutdown -h now\n");
            let mut args = vec![
                "aws".into(),
                "ec2".into(),
                "run-instances".into(),
                "--region".into(),
                region.clone(),
                "--instance-type".into(),
                machine_type.clone(),
                "--image-id".into(),
                image.clone(),
                "--instance-initiated-shutdown-behavior".into(),
                "terminate".into(),
                "--user-data".into(),
                user_data,
                "--tag-specifications".into(),
                format!(
                    "ResourceType=instance,Tags=[{{Key=Name,Value={job_name}}},{{Key=ManagedBy,Value=instantcompute}}]"
                ),
            ];
            if spot {
                args.push("--instance-market-options".into());
                args.push("MarketType=spot,SpotOptions={SpotInstanceType=one-time,InstanceInterruptionBehavior=terminate}".into());
            }
            (
                args,
                None,
                "Launches an ephemeral EC2 instance (Spot when --spot is set) that auto-terminates on shutdown.".into(),
            )
        }
        "aws-fargate" => {
            let cluster = project_opt
                .clone()
                .unwrap_or_else(|| "instantcompute".into());
            let overrides = json!({
                "containerOverrides": [{
                    "name": "runner",
                    "command": ["/bin/sh", "-c", cmd_joined]
                }]
            });
            let mut args = vec![
                "aws".into(),
                "ecs".into(),
                "run-task".into(),
                "--region".into(),
                region.clone(),
                "--cluster".into(),
                cluster,
                "--task-definition".into(),
                image.clone(),
                "--overrides".into(),
                overrides.to_string(),
            ];
            if spot {
                args.push("--capacity-provider-strategy".into());
                args.push("capacityProvider=FARGATE_SPOT,weight=1".into());
            } else {
                args.push("--launch-type".into());
                args.push("FARGATE".into());
            }
            (
                args,
                None,
                "Runs a serverless ephemeral AWS ECS Fargate task (FARGATE_SPOT when --spot is set).".into(),
            )
        }
        "aws-codebuild" => {
            let cb_project = project_opt
                .clone()
                .unwrap_or_else(|| "instantcompute".into());
            let buildspec =
                format!("version: 0.2\nphases:\n  build:\n    commands:\n      - {cmd_joined}\n");
            let args = vec![
                "aws".into(),
                "codebuild".into(),
                "start-build".into(),
                "--region".into(),
                region.clone(),
                "--project-name".into(),
                cb_project,
                "--compute-type-override".into(),
                machine_type.clone(),
                "--image-override".into(),
                image.clone(),
                "--buildspec-override".into(),
                buildspec,
            ];
            (
                args,
                None,
                "Starts an ephemeral AWS CodeBuild sandbox with per-minute billing.".into(),
            )
        }
        "agentcore" => {
            let args = vec![
                "aws".into(),
                "bedrock-agentcore".into(),
                "invoke-code-interpreter".into(),
                "--region".into(),
                region.clone(),
                "--name".into(),
                job_name.clone(),
                "--arguments".into(),
                json!({ "command": cmd_joined }).to_string(),
            ];
            (
                args,
                None,
                "Invokes an ephemeral AWS Bedrock AgentCore sandbox session.".into(),
            )
        }
        "hetzner" => {
            let args = vec![
                "hcloud".into(),
                "server".into(),
                "create".into(),
                "--name".into(),
                job_name.clone(),
                "--type".into(),
                machine_type.clone(),
                "--image".into(),
                image.clone(),
                "--location".into(),
                region.clone(),
                "--label".into(),
                "managed-by=instantcompute".into(),
            ];
            let cleanup = vec![
                "hcloud".into(),
                "server".into(),
                "delete".into(),
                job_name.clone(),
            ];
            (
                args,
                Some(cleanup),
                "Creates an ephemeral Hetzner Cloud server with automatic cleanup.".into(),
            )
        }
        "digitalocean" => {
            let args = vec![
                "doctl".into(),
                "compute".into(),
                "droplet".into(),
                "create".into(),
                job_name.clone(),
                "--region".into(),
                region.clone(),
                "--size".into(),
                machine_type.clone(),
                "--image".into(),
                image.clone(),
                "--tag-name".into(),
                "instantcompute".into(),
            ];
            let cleanup = vec![
                "doctl".into(),
                "compute".into(),
                "droplet".into(),
                "delete".into(),
                job_name.clone(),
                "--force".into(),
            ];
            (
                args,
                Some(cleanup),
                "Creates an ephemeral DigitalOcean Droplet with automatic cleanup.".into(),
            )
        }
        "modal" => {
            let args = vec![
                "modal".into(),
                "shell".into(),
                "--image".into(),
                image.clone(),
                "--cmd".into(),
                cmd_joined,
            ];
            (
                args,
                None,
                "Executes inside a serverless ephemeral Modal Sandbox.".into(),
            )
        }
        other => {
            // PandaCode-compatible sandbox/cloud providers (cloudflare, colab, vultr, runpod,
            // vercel, codesandbox, runloop, blaxel, tensorlake, freestyle, railway, instabox, boat, e2b, daytona)
            // dispatch cleanly via the external `ic-panda` or `ic-provider-<id>` plugin protocol.
            let plugin_bin = format!("ic-provider-{other}");
            let payload = json!({
                "protocol": 1,
                "op": "exec",
                "payload": {
                    "provider": other,
                    "job_name": job_name,
                    "region": region,
                    "project": project_opt,
                    "machine_type": machine_type,
                    "image": image,
                    "spot": spot,
                    "timeout_seconds": timeout_seconds,
                    "command": command
                }
            });
            let args = vec![plugin_bin, payload.to_string()];
            (
                args,
                None,
                format!(
                    "Dispatches ephemeral execution for '{other}' via InstantCompute plugin protocol (compatible with PandaCode bridge)."
                ),
            )
        }
    };

    Ok(EphemeralPlan {
        provider: spec.id.into(),
        job_name,
        region,
        project: project_opt,
        machine_type,
        image,
        spot,
        timeout_seconds,
        provision_cmd,
        cleanup_cmd,
        notes,
    })
}

pub fn run_command(cmd: &CloudCommand) -> Result<()> {
    match cmd {
        CloudCommand::List {
            family,
            json: as_json,
        } => {
            let items: Vec<&CloudProviderSpec> = CLOUD_PROVIDERS
                .iter()
                .filter(|p| {
                    family
                        .as_deref()
                        .is_none_or(|f| p.family.as_str().eq_ignore_ascii_case(f))
                })
                .collect();
            if *as_json {
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(());
            }
            println!(
                "{:<15} {:<10} {:<24} {:<6} {:<5} {:<10} PLATFORMS",
                "PROVIDER", "FAMILY", "MODE", "SPOT", "GPU", "PANDACODE"
            );
            for p in items {
                println!(
                    "{:<15} {:<10} {:<24} {:<6} {:<5} {:<10} {}",
                    p.id,
                    p.family.as_str(),
                    p.mode,
                    if p.supports_spot { "yes" } else { "-" },
                    if p.supports_gpu { "yes" } else { "-" },
                    if p.pandacode_parity {
                        "yes"
                    } else {
                        "ic-native"
                    },
                    p.platforms
                );
            }
        }
        CloudCommand::Check {
            provider,
            json: as_json,
        } => {
            let checks: Vec<ProviderReadiness> = if let Some(id) = provider {
                let spec =
                    find_provider(id).with_context(|| format!("unknown cloud provider '{id}'"))?;
                vec![check_readiness(spec)]
            } else {
                all_readiness()
            };
            if *as_json {
                println!("{}", serde_json::to_string_pretty(&checks)?);
                return Ok(());
            }
            println!(
                "{:<15} {:<10} {:<8} {:<12} {:<28} CLI",
                "PROVIDER", "FAMILY", "READY", "ENV", "MATCHED_ENV"
            );
            for c in checks {
                println!(
                    "{:<15} {:<10} {:<8} {:<12} {:<28} {}",
                    c.id,
                    c.family,
                    if c.ready { "yes" } else { "no" },
                    if c.env_configured { "set" } else { "missing" },
                    c.matched_env.as_deref().unwrap_or("-"),
                    match (&c.cli_bin, c.cli_installed) {
                        (Some(b), true) => format!("{b} (installed)"),
                        (Some(b), false) => format!("{b} (missing)"),
                        (None, _) => "api-only".into(),
                    }
                );
            }
        }
        CloudCommand::Run {
            provider,
            region,
            project,
            machine_type,
            image,
            spot,
            timeout_seconds,
            dry_run,
            command,
        } => {
            let plan = build_plan(
                provider,
                region.as_deref(),
                project.as_deref(),
                machine_type.as_deref(),
                image.as_deref(),
                *spot,
                *timeout_seconds,
                command,
            )?;
            if *dry_run {
                println!("{}", serde_json::to_string_pretty(&plan)?);
                return Ok(());
            }
            let (bin, args) = plan
                .provision_cmd
                .split_first()
                .context("empty provision command")?;
            if !bin_exists(bin) {
                bail!(
                    "required binary '{bin}' not found on PATH for provider '{}'. Install '{bin}' or run with --dry-run to inspect the provisioning command.",
                    plan.provider
                );
            }
            let status = Command::new(bin)
                .args(args)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()
                .with_context(|| format!("failed to execute '{bin}'"))?;
            if let Some(cleanup) = &plan.cleanup_cmd
                && let Some((cbin, cargs)) = cleanup.split_first()
                && bin_exists(cbin)
            {
                let _ = Command::new(cbin)
                    .args(cargs)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if !status.success() {
                bail!(
                    "ephemeral cloud job '{}' on '{}' exited with status {}",
                    plan.job_name,
                    plan.provider,
                    status
                );
            }
        }
    }
    Ok(())
}

pub fn readiness_json() -> Value {
    json!({
        "providers": all_readiness(),
        "total": CLOUD_PROVIDERS.len(),
        "ready_count": all_readiness().into_iter().filter(|p| p.ready).count()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_gcp_aws_and_all_pandacode_cloud_providers() {
        for required in [
            "gcloud",
            "gcp-cloudrun",
            "gcp-batch",
            "colab",
            "aws",
            "aws-fargate",
            "aws-codebuild",
            "agentcore",
            "digitalocean",
            "vultr",
            "hetzner",
            "runpod",
            "cloudflare",
            "modal",
            "vercel",
            "codesandbox",
            "runloop",
            "blaxel",
            "tensorlake",
            "freestyle",
            "railway",
            "instabox",
            "boat",
            "e2b",
            "daytona",
        ] {
            assert!(
                find_provider(required).is_some(),
                "missing expected provider '{required}'"
            );
        }
    }

    #[test]
    fn gcp_and_aws_ephemeral_plans_include_spot_and_auto_cleanup() {
        let gcp = build_plan(
            "gcloud",
            Some("us-central1-a"),
            Some("demo-proj"),
            Some("n2-standard-4"),
            None,
            true,
            600,
            &["echo".into(), "hello".into()],
        )
        .unwrap();
        assert!(
            gcp.provision_cmd
                .iter()
                .any(|a| a == "--provisioning-model=SPOT")
        );
        assert!(
            gcp.provision_cmd
                .iter()
                .any(|a| a == "--instance-termination-action=DELETE")
        );
        assert!(gcp.cleanup_cmd.is_some());

        let cloudrun = build_plan(
            "gcp-cloudrun",
            Some("us-central1"),
            Some("demo-proj"),
            None,
            Some("alpine:latest"),
            false,
            300,
            &["uname".into(), "-a".into()],
        )
        .unwrap();
        assert!(cloudrun.provision_cmd.iter().any(|a| a == "--execute-now"));
        assert!(cloudrun.cleanup_cmd.is_some());

        let fargate = build_plan(
            "aws-fargate",
            Some("us-east-1"),
            Some("ci-cluster"),
            None,
            Some("ic-runner:1"),
            true,
            900,
            &["cargo".into(), "test".into()],
        )
        .unwrap();
        assert!(
            fargate
                .provision_cmd
                .iter()
                .any(|a| a.contains("FARGATE_SPOT"))
        );

        let ec2 = build_plan(
            "aws",
            Some("us-west-2"),
            None,
            Some("c7g.large"),
            None,
            true,
            1200,
            &["pytest".into()],
        )
        .unwrap();
        assert!(
            ec2.provision_cmd
                .iter()
                .any(|a| a == "--instance-initiated-shutdown-behavior")
        );
        assert!(
            ec2.provision_cmd
                .iter()
                .any(|a| a.contains("MarketType=spot"))
        );
    }
}
