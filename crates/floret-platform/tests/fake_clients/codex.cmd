rem Stands in for `codex`.
set "state=%~dp0codex.txt"
rem Not one log for all tools: they run at the same time, and while one appends to
rem a file, the others cannot.
>>"%~dp0codex-calls.log" echo codex %*
goto %~2

:get
if exist "%state%" (
    type "%state%"
    exit /b 0
)
>&2 echo Error: No MCP server named 'floret' found.
exit /b 1

:add
rem mcp add floret -- <program> mcp
set "program=%~5"
set "program=%program:\=\\%"
>"%state%" echo {"name":"floret","enabled":true,"transport":{"type":"stdio","command":"%program%","args":["%~6"],"env":null}}
exit /b 0

:remove
del "%state%"
exit /b 0
