# Startup file of the demo shell; session.sh fills in @WORK@ and @SCENARIO@.
# It runs as root inside private namespaces, so these mounts are invisible
# outside the recording: the fixture home becomes /home/alice and /tmp is
# a fresh tmpfs.
set -e
mount --bind '@WORK@' /mnt
mount -t tmpfs tmpfs /home
mount -t tmpfs tmpfs /tmp
mkdir -p /home/alice
mount --bind /mnt/alice /home/alice
hostname laptop
set +e

export HOME=/home/alice USER=alice LOGNAME=alice LANG=C.UTF-8 EDITOR=vi
export PATH=/home/alice/bin:/usr/local/bin:/usr/bin:/bin
export ARTIFACTIZE_STATE_HOME=$HOME/.local/state/artifactize
export ARTIFACTIZE_REMOTE=off
cleanup_demo() {
    tmux -L artifactize-demo kill-server 2>/dev/null || true
}
trap cleanup_demo EXIT

# Every shell, including tmux panes, gets the same short prompt.
cat >/home/alice/.pane-rc <<'EOF'
export PATH=/home/alice/bin:/usr/local/bin:/usr/bin:/bin LANG=C.UTF-8
PS1='\[\e[38;2;62;224;143m\]${USER}@$(hostname)\[\e[0m\] \[\e[38;2;139;150;168m\]\w\[\e[0m\] $ '
EOF
. /home/alice/.pane-rc

case '@SCENARIO@' in
reuse) cd ~/shop ;;
change)
    cd ~/shop
    artifactize verify --all --wait >/dev/null 2>&1
    ;;
human) cd ~/brand ;;
esac
clear
