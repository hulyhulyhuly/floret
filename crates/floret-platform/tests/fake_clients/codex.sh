# Stands in for `codex`. Uses nothing but the shell: its PATH has only this folder.
here=${0%/*}
state=$here/codex.txt
echo "codex $*" >>"$here/codex-calls.log"
case "$2" in
get)
    if [ ! -s "$state" ]; then
        echo "Error: No MCP server named 'floret' found." >&2
        exit 1
    fi
    while IFS= read -r line; do printf '%s\n' "$line"; done <"$state"
    ;;
# mcp add floret -- <program> mcp
add) printf '{"name":"floret","enabled":true,"transport":{"type":"stdio","command":"%s","args":["%s"],"env":null}}\n' "$5" "$6" >"$state" ;;
remove) : >"$state" ;;
esac
