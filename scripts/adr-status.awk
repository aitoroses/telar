BEGIN {
    external_adrs["https://github.com/aitoroses/telar-guild/blob/c573fdb88adde9e13e7a375fd87591072fe376a1/docs/adr/0115-work-arrives-as-a-spec-issue-and-outcomes-are-its-tickets.md"] = 1
    external_adrs["https://github.com/aitoroses/telar-guild/blob/f841aaa22f41917b9b58dd793bd6a0a5ff8c1b43/docs/adr/0004-seven-roles-and-the-hubs-four-jobs-go-to-four-places.md"] = 1
    for (arg = 1; arg < ARGC; arg++) {
        name = ARGV[arg]
        sub(/^.*\//, "", name)
        adrs[name] = ARGV[arg]
    }
}

function fail(message) {
    print file ": " message
    failed = 1
}

function check_section() {
    if (section == "Status" && !content)
        fail("add a value under ## Status")
    if ((section == "Superseded" || section == "Amended") && !successor)
        fail("link to a successor ADR under ## " section)
}

function check_file() {
    check_section()
    if (changed && !markers[changed])
        fail("add ## " changed " with a successor ADR link")
}

FILENAME != file {
    if (file != "")
        check_file()
    file = FILENAME
    section = ""
    changed = ""
    delete markers["Amended"]
    delete markers["Superseded"]
    fence = ""
}

$0 ~ /^(```|~~~)/ {
    delimiter = substr($0, 1, 3)
    if (fence == delimiter)
        fence = ""
    else if (!length(fence))
        fence = delimiter
    next
}

length(fence) { next }

/^#+ / {
    check_section()
    section = $0
    if (!sub(/^## /, "", section))
        section = ""
    sub(/[[:space:]]+$/, "", section)
    if (section == "Status")
        has_status[file] = 1
    if (section == "Superseded" || section == "Amended")
        markers[section] = 1
    content = 0
    successor = 0
    next
}

section == "Status" && /[^[:space:]]/ {
    if (!content && match($0, /^[[:space:]]*(Amended|Superseded)([.:[:space:]]|$)/)) {
        changed = substr($0, RSTART, RLENGTH)
        gsub(/^[[:space:]]+|[.:[:space:]]+$/, "", changed)
    }
    content = 1
}

section == "Superseded" || section == "Amended" {
    rest = $0
    while (match(rest, /\]\(((\.\/)|https:\/\/github\.com\/[a-zA-Z0-9_.-]+\/[a-zA-Z0-9_.-]+\/blob\/[0-9a-f]+\/docs\/adr\/)?[0-9][0-9][0-9][0-9]-[a-z0-9-]+\.md(#[^)]*)?\)/)) {
        target = substr(rest, RSTART + 2, RLENGTH - 3)
        rest = substr(rest, RSTART + RLENGTH)
        sub(/^\.\//, "", target)
        sub(/#.*/, "", target)
        if (target in external_adrs)
            successor = 1
        else if (target ~ /^https:/)
            fail("unregistered external successor ADR " target)
        else if (!(target in adrs) || adrs[target] == file)
            fail("invalid successor ADR " target)
        else
            successor = 1
    }
}

END {
    if (file != "")
        check_file()
    for (name in adrs) {
        file = adrs[name]
        if (!has_status[file])
            fail("add ## Status")
    }
    exit failed
}
