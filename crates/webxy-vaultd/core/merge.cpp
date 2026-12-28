#include "merge.h"

#include "core/Clock.h"
#include "core/CustomData.h"
#include "core/Database.h"
#include "core/Entry.h"
#include "core/EntryAttachments.h"
#include "core/EntryAttributes.h"
#include "core/Group.h"
#include "core/Merger.h"
#include "core/Metadata.h"
#include "keys/CompositeKey.h"

#include <QCryptographicHash>
#include <QDataStream>
#include <QFile>
#include <QFileInfo>
#include <QHash>
#include <QSet>

#include <algorithm>

#include <cerrno>
#include <cstdio>
#include <fcntl.h>

namespace
{
    // What KeePassXC reads of a file to tell that another program saved it. A
    // kdbx file begins with random bytes that are new each time it is saved.
    constexpr qint64 START = 1024;

    QByteArray start(const QString& path)
    {
        QFile file(path);
        return file.open(QIODevice::ReadOnly) ? file.read(START) : QByteArray();
    }

    QString printed(const QByteArray& start)
    {
        return start.isEmpty() ? QString() : QCryptographicHash::hash(start, QCryptographicHash::Sha256).toHex();
    }

    // Empty when it is not the file that `db` was read from or saved to.
    QString printOf(const Database& db, const QString& path)
    {
        const auto now = start(path);
        const auto& known = db.fileBlockHash();
        const bool same = known.isEmpty() || known == QCryptographicHash::hash(now, QCryptographicHash::Md5);
        return same ? printed(now) : QString();
    }

    int move(const QString& from, const QString& to, unsigned how)
    {
        return renameat2(AT_FDCWD, QFile::encodeName(from), AT_FDCWD, QFile::encodeName(to), how);
    }

    enum class Opened
    {
        Yes,
        WrongKey,
        No,
    };

    Opened open(Database& db, const QString& path, const QSharedPointer<CompositeKey>& key, QString* why)
    {
        if (db.open(path, key, why)) {
            return Opened::Yes;
        }
        return why->contains("Invalid credentials") ? Opened::WrongKey : Opened::No;
    }

    QDateTime changed(const TimeInfo& times)
    {
        return Clock::serialized(times.lastModificationTime());
    }

    QDateTime moved(const TimeInfo& times)
    {
        return Clock::serialized(times.locationChanged());
    }

    struct Contents
    {
        QHash<QUuid, Entry*> entries;
        QHash<QUuid, Group*> groups;
        QHash<QUuid, QDateTime> deleted;
        Group* bin = nullptr;

        explicit Contents(Database& db)
            : bin(db.metadata()->recycleBin())
        {
            for (auto* entry : db.rootGroup()->entriesRecursive()) {
                entries[entry->uuid()] = entry;
            }
            for (auto* group : db.rootGroup()->groupsRecursive(false)) {
                groups[group->uuid()] = group;
            }
            for (const auto& gone : db.deletedObjects()) {
                const auto at = Clock::serialized(gone.deletionTime);
                const auto known = deleted.constFind(gone.uuid);
                if (known == deleted.constEnd() || at > *known) {
                    deleted[gone.uuid] = at;
                }
            }
        }

        bool removed(const QUuid& id, const TimeInfo& times) const
        {
            const auto at = deleted.constFind(id);
            return at != deleted.constEnd() && changed(times) <= *at;
        }
    };

    // The merge changes no times but those it means to.
    void holdTimes(Database& db)
    {
        for (auto* entry : db.rootGroup()->entriesRecursive()) {
            entry->setUpdateTimeinfo(false);
        }
        for (auto* group : db.rootGroup()->groupsRecursive(true)) {
            group->setUpdateTimeinfo(false);
        }
    }

    QSet<QDateTime> versions(const Entry* entry)
    {
        QSet<QDateTime> times{changed(entry->timeInfo())};
        for (const auto* old : entry->historyItems()) {
            times.insert(changed(old->timeInfo()));
        }
        return times;
    }

    // A history that is full lacks nothing that is older than all it has.
    bool lacksHistory(const Entry* one, const Entry* other, int limit)
    {
        const auto& kept = one->historyItems();
        const bool full = limit >= 0 && kept.size() >= limit;
        const auto have = versions(one);
        const auto oldest = *std::min_element(have.begin(), have.end());
        const auto theirs = versions(other);
        return std::any_of(theirs.begin(), theirs.end(), [&](const QDateTime& time) {
            return !have.contains(time) && !(full && (time < oldest || limit == 0));
        });
    }

    QByteArray written(const Entry* entry)
    {
        QByteArray all;
        QDataStream out(&all, QIODevice::WriteOnly);
        auto names = entry->attributes()->keys();
        std::sort(names.begin(), names.end());
        for (const auto& name : names) {
            out << name << entry->attributes()->value(name) << entry->attributes()->isProtected(name);
        }
        auto files = entry->attachments()->keys();
        std::sort(files.begin(), files.end());
        for (const auto& file : files) {
            out << file << entry->attachments()->value(file);
        }
        out << entry->tags() << entry->overrideUrl() << entry->timeInfo().expires();
        return all;
    }

    // Saved in the same second on two devices, and not the same.
    bool tied(const Entry* one, const Entry* other)
    {
        return changed(one->timeInfo()) == changed(other->timeInfo()) && written(one) != written(other);
    }

    bool strays(const Entry* one, const Entry* other)
    {
        return one->group()->uuid() != other->group()->uuid();
    }

    bool strays(const Group* one, const Group* other)
    {
        const auto *here = one->parentGroup(), *there = other->parentGroup();
        return here && there && here->uuid() != there->uuid();
    }

    template <typename Thing> void moveBack(Thing* thing, const QDateTime& when)
    {
        auto times = thing->timeInfo();
        times.setLocationChanged(when);
        thing->setTimeInfo(times);
    }

    // Whether `one` would get something from `other`.
    bool lacks(Database& one, Database& other)
    {
        const Contents ours(one), theirs(other);
        const int limit = one.metadata()->historyMaxItems();
        for (const auto* entry : theirs.entries) {
            const auto* mine = ours.entries.value(entry->uuid());
            if (!mine) {
                if (!ours.removed(entry->uuid(), entry->timeInfo())) {
                    return true;
                }
                continue;
            }
            const auto here = moved(mine->timeInfo()), there = moved(entry->timeInfo());
            if (changed(mine->timeInfo()) < changed(entry->timeInfo()) || tied(mine, entry) || here < there
                || (here == there && strays(mine, entry))
                || lacksHistory(mine, entry, limit)) {
                return true;
            }
        }
        for (const auto* group : theirs.groups) {
            const auto* mine = ours.groups.value(group->uuid());
            if (!mine) {
                if (!ours.removed(group->uuid(), group->timeInfo())) {
                    return true;
                }
            } else if (changed(mine->timeInfo()) < changed(group->timeInfo())
                       || moved(mine->timeInfo()) < moved(group->timeInfo())
                       || (moved(mine->timeInfo()) == moved(group->timeInfo()) && strays(mine, group))) {
                return true;
            }
        }
        for (auto gone = theirs.deleted.constBegin(); gone != theirs.deleted.constEnd(); ++gone) {
            const auto* entry = ours.entries.value(gone.key());
            const auto* group = ours.groups.value(gone.key());
            const bool since = (entry && changed(entry->timeInfo()) > *gone) || (group && changed(group->timeInfo()) > *gone);
            const auto known = ours.deleted.constFind(gone.key());
            if (!since && (known == ours.deleted.constEnd() || *known < *gone)) {
                return true;
            }
        }
        if (!theirs.bin || theirs.bin == ours.bin || ours.removed(theirs.bin->uuid(), theirs.bin->timeInfo())) {
            return false;
        }
        return !ours.bin || theirs.bin->uuid() < ours.bin->uuid();
    }

    bool isOther(const Entry* entry, const QDateTime& when, const QByteArray& than)
    {
        const auto& old = entry->historyItems();
        return std::any_of(old.begin(), old.end(), [&](const Entry* one) {
            return changed(one->timeInfo()) == when && written(one) != than;
        });
    }

    // What was changed from the other's version is newer than that, whatever the
    // clock of the device said.
    void settleClocks(Database& one, Database& other)
    {
        const Contents ours(one), theirs(other);
        const auto settle = [](Entry* entry, const Entry* from) {
            const auto when = changed(from->timeInfo());
            const auto history = entry->historyItems();
            const bool built = std::any_of(history.begin(), history.end(), [&](const Entry* old) {
                return changed(old->timeInfo()) == when && written(old) == written(from);
            });
            if (!built || when <= changed(entry->timeInfo())) {
                return;
            }
            auto times = entry->timeInfo();
            times.setLastModificationTime(when.addSecs(1));
            entry->setTimeInfo(times);
        };
        for (auto* entry : theirs.entries) {
            if (auto* mine = ours.entries.value(entry->uuid())) {
                settle(mine, entry);
                settle(entry, mine);
            }
        }
    }

    // KeePassXC keeps the copy at hand when two are of the same second, so two
    // devices would each keep their own for good. The one that loses becomes a
    // second older, and with that a version in the history, on both.
    void settleTies(Database& one, Database& other)
    {
        const auto earlier = [](const QDateTime& time) { return time.addSecs(-1); };
        const Contents ours(one), theirs(other);
        for (auto* entry : theirs.entries) {
            auto* mine = ours.entries.value(entry->uuid());
            if (!mine) {
                continue;
            }
            if (tied(mine, entry)) {
                const auto hash = [](const Entry* of) { return QCryptographicHash::hash(written(of), QCryptographicHash::Sha256); };
                auto* loses = hash(mine) < hash(entry) ? mine : entry;
                auto times = loses->timeInfo();
                auto when = earlier(changed(times));
                // The other device may have been here first.
                while (isOther(mine, when, written(loses)) || isOther(entry, when, written(loses))) {
                    when = earlier(when);
                }
                times.setLastModificationTime(when);
                loses->setTimeInfo(times);
            }
            if (moved(mine->timeInfo()) == moved(entry->timeInfo()) && strays(mine, entry)) {
                auto* loses = mine->group()->uuid() < entry->group()->uuid() ? entry : mine;
                moveBack(loses, earlier(moved(loses->timeInfo())));
            }
        }
        for (auto* group : theirs.groups) {
            auto* mine = ours.groups.value(group->uuid());
            if (mine && moved(mine->timeInfo()) == moved(group->timeInfo()) && strays(mine, group)) {
                auto* loses = mine->parentGroup()->uuid() < group->parentGroup()->uuid() ? group : mine;
                moveBack(loses, earlier(moved(loses->timeInfo())));
            }
        }
    }

    // KeePassXC's merge would hang two groups that were moved into each other
    // on one another, and never end. The move that is not shared yet is undone.
    void settleCircles(Database& one, Database& other)
    {
        const Contents ours(one), theirs(other);
        const auto above = [&](const QUuid& id) {
            const auto *mine = ours.groups.value(id), *their = theirs.groups.value(id);
            const auto* group = !mine || (their && moved(mine->timeInfo()) < moved(their->timeInfo())) ? their : mine;
            return group && group->parentGroup() ? group->parentGroup()->uuid() : QUuid();
        };
        const auto circles = [&](const QUuid& id) {
            QSet<QUuid> met;
            for (auto at = above(id); !at.isNull() && !met.contains(at); at = above(at)) {
                if (at == id) {
                    return true;
                }
                met.insert(at);
            }
            return false;
        };
        for (auto* mine : ours.groups) {
            const auto* their = theirs.groups.value(mine->uuid());
            if (their && strays(mine, their) && moved(their->timeInfo()) < moved(mine->timeInfo()) && circles(mine->uuid())) {
                mine->setParent(one.rootGroup(), -1, false);
                moveBack(mine, moved(their->timeInfo()).addSecs(-1));
            }
        }
    }

    // Of two deletions KeePassXC goes by the first. What was changed between
    // them would come back from one device and be deleted by the other for good.
    void settleDeletions(Database& one, Database& other)
    {
        const Contents ours(one), theirs(other);
        for (auto* db : {&one, &other}) {
            auto deletions = db->deletedObjects();
            for (auto& gone : deletions) {
                for (const auto* known : {&ours, &theirs}) {
                    gone.deletionTime = std::max(gone.deletionTime, known->deleted.value(gone.uuid, gone.deletionTime));
                }
            }
            db->setDeletedObjects(deletions);
        }
    }

    // KeePassXC's merge does not say which group is the recycle bin.
    void joinBins(Database& db, Group* second)
    {
        auto* meta = db.metadata();
        auto* bin = meta->recycleBin();
        if (!second || second == bin) {
            return;
        }
        if (!bin) {
            meta->setRecycleBin(second);
            return;
        }
        if (second->uuid() < bin->uuid()) {
            meta->setRecycleBin(second);
            std::swap(bin, second);
        }
        for (const auto* up = bin->parentGroup(); up; up = up->parentGroup()) {
            if (up == second) {
                bin->setParent(second->parentGroup(), -1, false);
                break;
            }
        }
        const auto entries = second->entries();
        for (auto* entry : entries) {
            entry->setGroup(bin, false);
        }
        const auto groups = second->children();
        for (auto* group : groups) {
            group->setParent(bin, -1, false);
        }
        delete second;
    }

    void takeIn(Database& db, Database& other)
    {
        settleClocks(db, other);
        settleTies(db, other);
        settleCircles(db, other);
        settleDeletions(db, other);
        const auto theirBin = other.metadata()->recycleBin() ? other.metadata()->recycleBin()->uuid() : QUuid();

        // With no limit, or a limit of one, KeePassXC's merge leaves the
        // histories as they are.
        auto* meta = db.metadata();
        const int limit = meta->historyMaxItems();
        int longest = 0;
        for (auto* in : {&db, &other}) {
            for (const auto* entry : in->rootGroup()->entriesRecursive()) {
                longest = std::max(longest, entry->historyItems().size());
            }
        }
        meta->setHistoryMaxItems(2 * longest + 2);
        Merger merger(&other, &db);
        merger.setForcedMergeMode(Group::Synchronize);
        merger.setSkipDatabaseCustomData(true);
        merger.merge();
        meta->setHistoryMaxItems(limit);
        holdTimes(db);

        // KeePassXC moves an entry without when it was moved.
        const Contents ours(db), theirs(other);
        for (const auto* entry : theirs.entries) {
            if (auto* mine = ours.entries.value(entry->uuid())) {
                mine->truncateHistory();
                if (moved(mine->timeInfo()) < moved(entry->timeInfo())) {
                    auto times = mine->timeInfo();
                    times.setLocationChanged(entry->timeInfo().locationChanged());
                    mine->setTimeInfo(times);
                }
            }
        }
        for (const auto* group : theirs.groups) {
            auto* mine = ours.groups.value(group->uuid());
            if (mine && moved(mine->timeInfo()) < moved(group->timeInfo())) {
                auto times = mine->timeInfo();
                times.setLocationChanged(group->timeInfo().locationChanged());
                mine->setTimeInfo(times);
            }
        }

        joinBins(db, ours.groups.value(theirBin));
    }

    QJsonObject failed(const QString& why)
    {
        return {{"error", why}};
    }
} // namespace

const QString Shared::PIN = "webxy-vault pin ";
const QString Shared::REPLACED = "another program saved the vault at the same time. Try again.";

// KeePassXC looks whether the file is still the one it read, then takes a second
// to derive the key, and then writes over whatever is there. So the new file is
// made beside the vault, and the two change places: what comes out must be what
// was read.
QString Shared::write(Database& db, const QString& vault, QString* print)
{
    if (printOf(db, vault).isEmpty()) {
        return REPLACED;
    }
    const auto read = start(vault);
    const QFileInfo named(vault), file(named.canonicalFilePath());
    const auto place = file.filePath(), next = file.path() + "/." + file.fileName() + ".saving";
    const auto before = named.path() + "/" + named.completeBaseName() + ".old.kdbx";
    QString why;
    const bool saved = db.saveAs(next, Database::Atomic, QString(), &why);
    db.setFilePath(vault);
    const auto ours = start(next);
    const auto fail = [&](const QString& what) {
        QFile::remove(next);
        return what;
    };
    if (!saved || ours.isEmpty()) {
        return fail("the vault was not saved: " + why);
    }
    if (move(next, place, RENAME_EXCHANGE) != 0) {
        if (errno == ENOENT) {
            return fail(REPLACED);
        }
        // Not every file system can.
        if (start(place) != read) {
            return fail(REPLACED);
        }
        QFile::remove(before);
        if (!QFile::copy(place, before) || move(next, place, 0) != 0) {
            return fail("the vault was not saved: it could not be put in its place");
        }
    } else if (start(next) != read) {
        // Whoever saved in this moment too has its file kept beside the vault.
        move(next, place, RENAME_EXCHANGE);
        if (start(next) != ours) {
            move(next, before, 0);
        }
        return fail(REPLACED);
    } else if (move(next, before, 0) != 0) {
        QFile::remove(next);
    }
    if (print) {
        *print = printed(ours);
    }
    return QString();
}

QJsonObject Shared::copy(const QString& vault, const QSharedPointer<CompositeKey>& key, const QString& to)
{
    QString why;
    Database db;
    switch (open(db, vault, key, &why)) {
    case Opened::WrongKey:
        return {{"shut", true}};
    case Opened::No:
        return failed(why);
    case Opened::Yes:
        break;
    }
    const auto from = printOf(db, vault);
    if (from.isEmpty()) {
        return {{"again", true}};
    }
    auto* data = db.metadata()->customData();
    for (const auto& name : data->keys()) {
        if (name.startsWith(PIN)) {
            data->remove(name);
        }
    }
    if (!db.saveAs(to, Database::Atomic, QString(), &why)) {
        return failed("the copy to send was not made: " + why);
    }
    return {{"copied", from}};
}

QJsonObject Shared::merge(const QString& vault,
                          QSharedPointer<CompositeKey>& key,
                          const QString& from,
                          const QSharedPointer<CompositeKey>& other)
{
    QString why;
    Database db, shared;
    switch (open(db, vault, key, &why)) {
    case Opened::WrongKey:
        return {{"shut", true}};
    case Opened::No:
        return failed(why);
    case Opened::Yes:
        break;
    }
    auto print = printOf(db, vault);
    if (print.isEmpty()) {
        return {{"again", true}};
    }
    switch (open(shared, from, other ? other : key, &why)) {
    case Opened::WrongKey:
        return {{"other_key", true}};
    case Opened::No:
        return failed("the shared copy: " + why);
    case Opened::Yes:
        break;
    }
    if (db.rootGroup()->uuid() != shared.rootGroup()->uuid()) {
        return {{"unrelated", true}};
    }
    holdTimes(db);
    holdTimes(shared);

    const auto ourKey = db.metadata()->databaseKeyChanged(), theirKey = shared.metadata()->databaseKeyChanged();
    const bool rekey = other && ourKey < theirKey;
    const bool takes = lacks(db, shared);
    if (takes) {
        takeIn(db, shared);
    }
    if (rekey) {
        if (!db.setKey(other, false, true)) {
            return failed("the vault did not take the new password: " + db.keyError());
        }
        db.metadata()->setDatabaseKeyChanged(theirKey);
    }
    if (takes || rekey) {
        const auto wrong = write(db, vault, &print);
        if (wrong == REPLACED) {
            return {{"again", true}};
        }
        if (!wrong.isEmpty()) {
            return failed(wrong);
        }
    }
    if (rekey) {
        key = other;
    }
    return {{"merged", print}, {"more", (other && !rekey) || lacks(shared, db)}};
}
