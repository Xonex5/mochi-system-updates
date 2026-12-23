.pragma library

// Brings a ListModel in line with `rows` in place: it removes, inserts and
// changes only what differs, so the list keeps its scroll position and the
// delegates of the rows that stay. Rows are {key, group, name, old, new, mark}.
// An update that is done only takes rows away, and a new check adds a few, so
// the rows that stay are nearly always in the same order; one that isn't is
// taken out and put back in its place.
function sync(model, rows) {
    const wanted = new Set(rows.map(row => row.key));
    const present = new Set();
    for (let i = model.count - 1; i >= 0; i--) {
        const key = model.get(i).key;
        if (wanted.has(key))
            present.add(key);
        else
            model.remove(i);
    }
    rows.forEach((row, i) => {
        const item = {
            key: row.key,
            group: row.group,
            name: row.name,
            before: row.old,
            after: row.new,
            mark: row.mark
        };
        if (i < model.count && model.get(i).key === row.key) {
            const shown = model.get(i);
            for (const role of ["name", "before", "after", "mark"])
                if (shown[role] !== item[role])
                    model.setProperty(i, role, item[role]);
            return;
        }
        if (present.has(row.key)) {
            let from = i;
            while (from < model.count && model.get(from).key !== row.key)
                from++;
            if (from < model.count)
                model.remove(from);
        }
        model.insert(i, item);
    });
}

// "just now", "5 min ago", "3 h ago", "2 d ago", from two times in seconds.
function ago(time, now) {
    const seconds = Math.max(0, now - time);
    if (seconds < 60)
        return "just now";
    if (seconds < 3600)
        return `${Math.floor(seconds / 60)} min ago`;
    if (seconds < 86400)
        return `${Math.floor(seconds / 3600)} h ago`;
    return `${Math.floor(seconds / 86400)} d ago`;
}
