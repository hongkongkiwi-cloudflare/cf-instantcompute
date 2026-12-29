terraform {
  required_version = ">= 1.6.0"
  required_providers {
    local = {
      source  = "hashicorp/local"
      version = "~> 2.5"
    }
  }
}

variable "agent_name" {
  type        = string
  default     = "terraform-runner"
  description = "Unique runner agent identifier."
}

variable "daily_budget_cents" {
  type        = number
  default     = 0
  description = "Hard daily spending cap in cents (0 enforces free-only operation)."
}

variable "output_path" {
  type        = string
  default     = "runner.local.json"
  description = "Destination path for the rendered runner configuration."
}

resource "local_file" "runner_config" {
  filename        = var.output_path
  file_permission = "0600"
  content = jsonencode({
    agent              = var.agent_name
    local_only         = true
    daily_budget_cents = var.daily_budget_cents
    budget_policy = {
      allow_overages     = false
      allow_paid_starts  = var.daily_budget_cents > 0
      unknown_cost       = "deny"
    }
    scheduling = {
      strategy           = "lowest_cost"
      prefer_warm_hosts  = true
      bin_packing        = true
    }
    accounts = [
      {
        name     = "local-docker"
        provider = "docker"
        pools = [
          {
            name      = "default"
            label     = "instantcompute-shared-linux-x64"
            max_hosts = 1
            shared = {
              mode  = "concurrent"
              slots = 2
              image = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            }
          }
        ]
      }
    ]
  })
}

output "config_path" {
  value = local_file.runner_config.filename
}
