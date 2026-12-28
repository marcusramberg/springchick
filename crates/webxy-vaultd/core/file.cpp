#include "file.h"

#include "core/CustomData.h"
#include "core/Database.h"
#include "core/Metadata.h"
#include "crypto/Random.h"
#include "format/KeePass2Writer.h"

#include <QBuffer>
#include <QCryptographicHash>
#include <QFile>
#include <QFileInfo>

#include <cerrno>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <unistd.h>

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

    bool isOf(const Database& db, const QByteArray& start)
    {
        const auto& known = db.fileBlockHash();
        return known.isEmpty() || known == QCryptographicHash::hash(start, QCryptographicHash::Md5);
    }

    int move(const QString& from, const QString& to, unsigned how)
    {
        return renameat2(AT_FDCWD, QFile::encodeName(from), AT_FDCWD, QFile::encodeName(to), how);
    }
} // namespace

const QString VaultFile::REPLACED = "another program saved the vault at the same time. Try again.";

QString VaultFile::printOf(const Database& db, const QString& path)
{
    const auto now = start(path);
    return isOf(db, now) ? printed(now) : QString();
}

// KeePassXC's own way to a file says that it is saved when the disk was too
// full for the end of it.
QString VaultFile::store(Database& db, const QString& to)
{
    // As KeePassXC does: the size of a file is to say nothing of what is in it.
    const auto random = randomGen();
    db.metadata()->customData()->set(CustomData::RandomSlug, random->randomArray(random->randomUIntRange(64, 512)).toHex());
    QBuffer all;
    all.open(QIODevice::WriteOnly);
    KeePass2Writer writer;
    if (!writer.writeDatabase(&all, &db) || writer.hasError()) {
        return writer.errorString();
    }
    const auto failed = [&](int why) { return to + ": " + QString::fromLocal8Bit(strerror(why)); };
    QFile::remove(to);
    const int made = ::open(QFile::encodeName(to), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    if (made < 0) {
        return failed(errno);
    }
    QFile file;
    file.open(made, QIODevice::WriteOnly | QIODevice::Unbuffered, QFileDevice::AutoCloseHandle);
    errno = ENOSPC;
    const bool whole = file.write(all.data()) == all.size() && fsync(made) == 0;
    return whole ? QString() : failed(errno);
}

// KeePassXC looks whether the file is still the one it read, then takes a second
// to derive the key, and then writes over whatever is there. So the new file is
// made beside the vault, and the two change places: what comes out must be what
// was read.
QString VaultFile::write(Database& db, const QString& vault, QString* print)
{
    const auto read = start(vault);
    if (!isOf(db, read)) {
        return REPLACED;
    }
    const QFileInfo named(vault), file(named.canonicalFilePath());
    const auto place = file.filePath(), next = file.path() + "/." + file.fileName() + ".saving";
    const auto before = named.path() + "/" + named.completeBaseName() + ".old.kdbx";
    const auto fail = [&](const QString& what) {
        QFile::remove(next);
        return what;
    };
    const auto why = store(db, next);
    if (!why.isEmpty()) {
        return fail("the vault was not saved: " + why);
    }
    QFile::setPermissions(next, QFile::permissions(place));
    const auto ours = start(next);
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
    // Until then a power cut brings the old one back.
    const int folder = ::open(QFile::encodeName(file.path()), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    fsync(folder);
    ::close(folder);
    if (print) {
        *print = printed(ours);
    }
    return QString();
}
