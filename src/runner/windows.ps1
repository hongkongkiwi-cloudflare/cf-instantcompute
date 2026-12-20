$ErrorActionPreference = 'Stop'
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { exit 1 }
New-Item -ItemType Directory -Path "$HOME\ic-runner" | Out-Null
Set-Location "$HOME\ic-runner"
Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/actions/runner/releases/download/v2.339.1/actions-runner-win-x64-2.339.1.zip' -OutFile runner.zip
if ((Get-FileHash runner.zip -Algorithm SHA256).Hash -ne 'f9db00513c1fd98332b2a58c3a4ddc9598074e90f729f465c71a3057048ec54d') { exit 1 }
Expand-Archive runner.zip -DestinationPath .
& .\bin\Runner.Listener.exe --version
exit $LASTEXITCODE
