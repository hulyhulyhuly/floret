# Stands in for `gemini`. Uses nothing but the shell: its PATH has only this folder.
here=${0%/*}
state=$here/gemini.txt
echo "gemini $*" >>"$here/gemini-calls.log"
case "$2" in
list)
    if [ ! -s "$state" ]; then
        echo "No MCP servers configured."
        exit 0
    fi
    echo "Configured MCP servers:"
    echo
    while IFS= read -r line; do printf '%s\n' "$line"; done <"$state"
    ;;
# mcp add --scope user floret <program> mcp
add) echo "✗ floret: $6 $7 (stdio) - Disconnected" >"$state" ;;
remove) : >"$state" ;;
esac
