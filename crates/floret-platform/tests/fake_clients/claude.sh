# Stands in for `claude`. Uses nothing but the shell: its PATH has only this folder.
here=${0%/*}
state=$here/claude.txt
echo "claude $*" >>"$here/claude-calls.log"
case "$2" in
get)
    if [ ! -s "$state" ]; then
        echo 'No MCP server named "floret". Configured servers: other' >&2
        exit 1
    fi
    while IFS= read -r line; do printf '%s\n' "$line"; done <"$state"
    ;;
add)
    if [ -s "$state" ]; then
        echo "MCP server floret already exists in user config" >&2
        exit 1
    fi
    # mcp add --scope user floret -- <program> mcp
    {
        echo "floret:"
        echo "  Scope: User config (available in all your projects)"
        echo "  Type: stdio"
        echo "  Command: $7"
        echo "  Args: $8"
    } >"$state"
    ;;
remove) : >"$state" ;;
esac
