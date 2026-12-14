# Throwaway proof for #2263: fails on purpose so ci-ok's summary shows the log tail. Never merged.
Write-Host 'warning: this line is compiler noise'
Write-Host '::error::forged workflow command from the log'
Write-Host 'FAIL: proof test failed on purpose (#2263)'
exit 1
