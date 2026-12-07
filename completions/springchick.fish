# Candidates come from the binary. This is `springchick --bpaf-complete-style-fish`.
function _bpaf_dynamic_completion
    set -l current (commandline --tokenize --current-process)
    set -l tmpline --bpaf-complete-rev=9 $current[2..]
    if test (commandline --current-process) != (string trim (commandline --current-process))
        set tmpline $tmpline ""
    end
    eval $current[1] \"$tmpline\"
end

complete --no-files --command springchick --arguments '(_bpaf_dynamic_completion)'
# bpaf offers fish no filenames: these are the two places a path goes.
function __springchick_wants_path
    set -l before (commandline --tokenize --cut-at-cursor --current-process)
    test "$before[2..]" = screenshot; or test "$before[2..]" = "record start"
end
complete --command springchick --condition __springchick_wants_path --force-files
