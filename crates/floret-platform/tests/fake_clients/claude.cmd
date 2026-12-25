rem Stands in for `claude`.
set "state=%~dp0claude.txt"
rem Not one log for all tools: they run at the same time, and while one appends to
rem a file, the others cannot.
>>"%~dp0claude-calls.log" echo claude %*
goto %~2

:get
if exist "%state%" (
    type "%state%"
    exit /b 0
)
>&2 echo No MCP server named "floret". Configured servers: other
exit /b 1

:add
if exist "%state%" (
    >&2 echo MCP server floret already exists in user config
    exit /b 1
)
rem mcp add --scope user floret -- <program> mcp
>"%state%" echo floret:
>>"%state%" echo   Scope: User config (available in all your projects)
>>"%state%" echo   Type: stdio
>>"%state%" echo   Command: %~7
>>"%state%" echo   Args: %~8
exit /b 0

:remove
del "%state%"
exit /b 0
