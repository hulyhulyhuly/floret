rem Stands in for `gemini`.
set "state=%~dp0gemini.txt"
rem Not one log for all tools: they run at the same time, and while one appends to
rem a file, the others cannot.
>>"%~dp0gemini-calls.log" echo gemini %*
goto %~2

:list
if not exist "%state%" (
    echo No MCP servers configured.
    exit /b 0
)
echo Configured MCP servers:
echo.
type "%state%"
exit /b 0

:add
rem mcp add --scope user floret <program> mcp
>"%state%" echo x floret: %~6 %~7 (stdio) - Disconnected
exit /b 0

:remove
del "%state%"
exit /b 0
