set -eu
test "$(uname -sm)" = "Darwin arm64"
mkdir "$HOME/ic-runner"
cd "$HOME/ic-runner"
curl -fsSL https://github.com/actions/runner/releases/download/v2.339.1/actions-runner-osx-arm64-2.339.1.tar.gz -o runner.tgz
echo '7858ee3f0b31047857e4d2a5ab1858ac57dc585152033cc3c806434376826962  runner.tgz' | shasum -a 256 -c -
tar xzf runner.tgz
./bin/Runner.Listener --version
