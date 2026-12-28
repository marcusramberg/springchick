#include "file.h"
#include "merge.h"

#include "BrowserMessageBuilder.h"
#include "BrowserPasskeys.h"
#include "BrowserPasskeysClient.h"
#include "PasskeyUtils.h"
#include "core/Bootstrap.h"
#include "core/Clock.h"
#include "core/CustomData.h"
#include "core/Database.h"
#include "core/Entry.h"
#include "core/EntryAttributes.h"
#include "core/EntryPlaceholders.h"
#include "core/Group.h"
#include "core/Metadata.h"
#include "core/PasswordGenerator.h"
#include "core/Totp.h"
#include "crypto/Crypto.h"
#include "crypto/Random.h"
#include "crypto/kdf/Argon2Kdf.h"
#include "keys/CompositeKey.h"
#include "keys/PasswordKey.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDesktopServices>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>

#include <algorithm>
#include <iostream>
#include <string>


// The one call KeePassXC's core makes into QtGui.
bool QDesktopServices::openUrl(const QUrl&)
{
    return false;
}

namespace
{
    using Attr = EntryAttributes;

    constexpr int LONGEST = 4096;
    const QString FORGETS = "the vault's settings keep no history, so the old password would be lost";

    QJsonObject error(const QString& why)
    {
        return {{"error", why}};
    }

    QJsonObject refused(int code)
    {
        return {{"refused", code}};
    }

    class Core
    {
    public:
        explicit Core(QString vault)
            : m_vault(std::move(vault))
        {
        }

        QJsonObject answer(const QJsonObject& asked)
        {
            const auto op = asked["op"].toString();
            if (op == "unlock") {
                return unlock(asked["password"].toString());
            }
            if (op == "pin") {
                return pin(asked["pin"].toString());
            }
            if (op == "set_pin") {
                return setPin(asked["pin"].toString());
            }
            if (op == "forget") {
                m_key.reset();
                m_before.reset();
                m_copied.reset();
                m_pending = {};
                return {{"ok", true}};
            }
            if (op == "drop") {
                m_pending = {};
                return {{"ok", true}};
            }
            if (op == "find") {
                return find(asked);
            }
            if (op == "finish") {
                const auto done = finish(asked["credential"].toString(), asked["joins"].toString());
                m_pending = {};
                return done;
            }
            if (op == "logins") {
                return logins(siteOf(asked));
            }
            if (op == "login") {
                const auto told = login(asked["origin"].toString(), asked["id"].toString());
                m_pending = {};
                return told;
            }
            if (op == "compare") {
                return compare(asked);
            }
            if (op == "save") {
                return save(asked);
            }
            if (op == "list") {
                return list();
            }
            if (op == "look") {
                return look(asked["entry"].toString());
            }
            if (op == "give") {
                const auto given = give(asked["id"].toString(), asked["field"].toString());
                m_pending = {};
                return given;
            }
            if (op == "add") {
                return add(asked["fields"].toObject());
            }
            if (op == "change") {
                m_pending = {};
                return change(asked["id"].toString(), asked["fields"].toObject());
            }
            if (op == "remove") {
                m_pending = {};
                return remove(asked["id"].toString());
            }
            if (op == "generate") {
                return {{"generated", generated()}};
            }
            if (op == "copy") {
                m_copied = m_key;
                return m_key ? shutBy(Shared::copy(m_vault, m_key, asked["to"].toString())) : error("the vault is locked");
            }
            if (op == "sent") {
                if (m_copied && m_key && m_copied->rawKey() == m_key->rawKey()) {
                    m_before.reset();
                }
                return {{"ok", true}};
            }
            if (op == "merge") {
                return merge(asked["from"].toString(), asked["password"].toString());
            }
            return error("unknown request");
        }

    private:
        // KeePassXC knows the public suffixes by Qt's own list, years old, so
        // the agent says which one the page's host ends in.
        struct Site
        {
            QString origin;
            QUrl url;
            QString suffix;
        };

        static Site siteOf(const QJsonObject& asked)
        {
            const auto origin = asked["origin"].toString();
            const QUrl url(origin);
            const bool web = url.scheme() == "https" || url.scheme() == "http";
            return {origin, web && !url.host().isEmpty() ? url : QUrl(), asked["suffix"].toString()};
        }

        struct Pending
        {
            QSharedPointer<Database> db;
            bool create = false;
            Site site;
            QJsonObject options;
            QUuid looked;
            QString user;
        };

        QSharedPointer<Database> open(const QSharedPointer<CompositeKey>& key, QString* why) const
        {
            auto db = QSharedPointer<Database>::create();
            return db->open(m_vault, key, why) ? db : nullptr;
        }

        static QSharedPointer<CompositeKey> keyOf(const QString& password)
        {
            auto key = QSharedPointer<CompositeKey>::create();
            key->addKey(QSharedPointer<PasswordKey>::create(password));
            return key;
        }

        // The password only when it is not this vault's own.
        QJsonObject merge(const QString& from, const QString& password)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            using Key = Shared::Key;
            const auto typed = password.isEmpty() ? nullptr : keyOf(password);
            const bool former = typed && m_before && typed->rawKey() == m_before->rawKey();
            const auto which = !typed ? Key::Vaults : former ? Key::FormerTyped : Key::Typed;
            auto did = Shared::merge(m_vault, m_key, from, typed ? typed : m_key, which);
            if (did.contains("merged") && !former) {
                m_before.reset();
            }
            if (did.contains("other_key") && !typed && m_before) {
                did = Shared::merge(m_vault, m_key, from, m_before, Key::Former);
            }
            return shutBy(did);
        }

        // What the server has opens with the password that was the vault's until
        // now, and does so until the server has the vault with its new one.
        QJsonObject shutBy(const QJsonObject& did)
        {
            if (did.contains("shut")) {
                m_before = std::exchange(m_key, nullptr);
            }
            return did;
        }

        QJsonObject unlock(const QString& password)
        {
            const auto key = keyOf(password);
            if (!QFileInfo::exists(m_vault)) {
                return error("there is no vault at " + m_vault);
            }
            QString why;
            const auto db = open(key, &why);
            if (!db) {
                return {{"wrong", why}};
            }
            if (m_key && m_key->rawKey() != key->rawKey()) {
                m_before = m_key;
            }
            m_key = key;
            return {{"ok", true}, {"pin", !pinOf(*db).isEmpty()}};
        }

        static QString pinName()
        {
            // Not QSysInfo::machineUniqueId(): nixpkgs' Qt says that there is none.
            QFile file("/etc/machine-id");
            const auto device = file.open(QIODevice::ReadOnly) ? file.readAll().trimmed() : QByteArray();
            if (device.isEmpty()) {
                return {};
            }
            const auto hash = QCryptographicHash::hash("webxy-vault pin " + device, QCryptographicHash::Sha256);
            return Shared::PIN + hash.toHex().left(32);
        }

        static QString pinOf(Database& db)
        {
            const auto name = pinName();
            return name.isEmpty() ? QString() : db.metadata()->customData()->value(name);
        }

        static QByteArray hashed(const QString& pin, const QByteArray& seed)
        {
            Argon2Kdf kdf(Argon2Kdf::Type::Argon2id);
            QByteArray hash;
            const bool done = kdf.setSeed(seed) && kdf.setRounds(ARGON2_DEFAULT_ROUNDS) && kdf.transform(pin.toUtf8(), hash);
            return done ? hash : QByteArray();
        }

        QJsonObject pin(const QString& typed) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto kept = pinOf(*db).split(' ');
            if (kept.size() != 2) {
                return {{"pin", "none"}};
            }
            const auto hash = hashed(typed, QByteArray::fromHex(kept[0].toLatin1()));
            const bool right = !hash.isEmpty() && hash == QByteArray::fromHex(kept[1].toLatin1());
            return {{"pin", right ? "right" : "wrong"}};
        }

        QJsonObject setPin(const QString& typed) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            const auto name = pinName();
            if (name.isEmpty()) {
                return error("there is no /etc/machine-id to keep a PIN for this device by");
            }
            const auto seed = randomGen()->randomArray(32);
            const auto hash = hashed(typed, seed);
            if (hash.isEmpty()) {
                return error("the PIN could not be hashed");
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            db->metadata()->customData()->set(name, QString::fromLatin1(seed.toHex() + ' ' + hash.toHex()));
            const auto wrong = write(*db);
            return wrong.isEmpty() ? QJsonObject{{"pin", "set"}} : error(wrong);
        }

        static bool usable(const Entry* entry, const QString& rpId)
        {
            return entry->hasPasskey() && !entry->isRecycled() && !hidden(entry)
                   && entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY) == rpId;
        }

        // A site's own name for the user can be a number that says nothing.
        static QString called(const Entry* entry)
        {
            const auto name = filled(entry, entry->username());
            return name.isEmpty() ? passkeyUtils()->getUsernameFromEntry(entry) : name;
        }

        static bool names(const QJsonArray& list, const QString& id)
        {
            for (const auto& one : list) {
                if (one.toObject()["id"].toString() == id) {
                    return true;
                }
            }
            return false;
        }

        QJsonObject find(const QJsonObject& asked)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            Pending next;
            next.create = asked["kind"].toString() == "create";
            next.site = siteOf(asked);
            const auto& origin = next.site.origin;
            if (!passkeyUtils()->isOriginAllowedWithLocalhost(true, origin) || origin.startsWith("file:")) {
                return refused(ERROR_PASSKEYS_ORIGIN_NOT_ALLOWED);
            }
            const auto publicKey = asked["publicKey"].toObject();
            const auto code =
                next.create ? browserPasskeysClient()->getCredentialCreationOptions(publicKey, origin, &next.options)
                            : browserPasskeysClient()->getAssertionOptions(publicKey, origin, &next.options);
            if (code) {
                return refused(code);
            }

            QString why;
            next.db = open(m_key, &why);
            if (!next.db) {
                return error(why);
            }

            const auto rpId = next.create ? next.options["rp"].toObject()["id"].toString() : next.options["rpId"].toString();
            const auto user = next.options["user"].toObject();
            const auto wrong = next.create ? unfit({user["name"], user["id"]}) : QString();
            if (!wrong.isEmpty()) {
                return error(wrong);
            }
            const auto allowed = next.options["allowCredentials"].toArray();
            const auto excluded = next.options["excludeCredentials"].toArray();
            QJsonArray accounts;
            for (const auto* entry : next.db->rootGroup()->entriesRecursive()) {
                if (!usable(entry, rpId)) {
                    continue;
                }
                const auto id = passkeyUtils()->getCredentialIdFromEntry(entry);
                if (next.create && names(excluded, id)) {
                    return refused(ERROR_PASSKEYS_CREDENTIAL_IS_EXCLUDED);
                }
                const bool wanted = next.create
                                        ? entry->attributes()->value(Attr::KPEX_PASSKEY_USER_HANDLE) == user["id"].toString()
                                        : allowed.isEmpty() || names(allowed, id);
                if (wanted) {
                    accounts.append(QJsonObject{{"id", id}, {"name", called(entry)}, {"title", entry->title()}});
                }
            }
            m_pending = next;
            QJsonObject found{{"site", rpId}, {"accounts", accounts}};
            if (next.create) {
                found["name"] = user["name"].toString();
                const auto* login = accounts.isEmpty() ? loginToJoin(next, rpId, user["name"].toString()) : nullptr;
                if (login) {
                    m_pending.user = filled(login, login->username());
                    found["joins"] = named(login, next.site, rpId);
                }
            }
            return found;
        }

        // One with no scheme is an https one.
        static QUrl addressed(const QString& address)
        {
            return QUrl(address.contains("://") ? address : "https://" + address);
        }

        // A login for a whole public suffix (github.io) is for none of the
        // sites under it.
        static bool covers(const QString& address, const Site& page)
        {
            const auto at = addressed(address);
            const auto port = [](const QUrl& url) { return url.port(url.scheme() == "https" ? 443 : 80); };
            const auto host = at.host();
            if (host.isEmpty() || at.scheme() != page.url.scheme() || port(at) != port(page.url)) {
                return false;
            }
            return host == page.url.host()
                   || (!page.suffix.isEmpty() && host.endsWith("." + page.suffix) && page.url.host().endsWith("." + host));
        }

        // Also where its passkey would be used.
        static bool fits(const QString& address, const Site& page, const QString& rpId)
        {
            const auto at = addressed(address);
            return covers(address, page) || (!rpId.isEmpty() && at.scheme() == page.url.scheme() && within(at.host(), rpId));
        }

        // As the agent tells the person of an entry: with the host that its
        // password is for, when that is not the page's own.
        static QJsonObject named(const Entry* entry, const Site& page, const QString& rpId = {})
        {
            QStringList hosts;
            for (const auto& address : addresses(entry)) {
                if (fits(address, page, rpId)) {
                    hosts.append(addressed(address).host());
                }
            }
            const bool here = hosts.isEmpty() || hosts.contains(page.url.host());
            return {{"id", entry->uuidToHex()},
                    {"name", filled(entry, entry->username())},
                    {"title", filled(entry, entry->title())},
                    {"host", here ? QString() : hosts.first()}};
        }

        // KeePassXC fills in {REF:P@T:Bank} with the password of "Bank", and takes
        // the backslashes off \{...\}. Its own containsPlaceholder passes
        // {x{PASSWORD}}, which 2.8.0 does not fill in.
        static bool fillsIn(const QString& text)
        {
            if (text.startsWith("\\{") && text.endsWith("\\}")) {
                return true;
            }
            using Type = EntryPlaceholders::PlaceholderType;
            QList<int> opened;
            for (int at = 0; at < text.size(); ++at) {
                if (text[at] == '{') {
                    opened.append(at);
                } else if (text[at] == '}' && !opened.isEmpty()) {
                    const auto from = opened.takeLast();
                    const auto type = EntryPlaceholders::placeholderType(text.mid(from, at - from + 1));
                    if (type != Type::NotPlaceholder && type != Type::Unknown) {
                        return true;
                    }
                }
            }
            return EntryPlaceholders::matchReference(text).hasMatch();
        }

        // KeePassXC writes a vault without these, and what is left of
        // {R\x01EF:P@T:Bank} is a placeholder.
        static bool leavesOut(const QString& text)
        {
            for (int at = 0; at < text.size(); ++at) {
                const auto one = text[at];
                const auto code = one.unicode();
                if (one.isHighSurrogate() && at + 1 < text.size() && text[at + 1].isLowSurrogate()) {
                    ++at;
                } else if (one.isSurrogate() || code > 0xFFFD || (code < 0x20 && code != '\t' && code != '\n' && code != '\r')
                           || (code >= 0x7F && code <= 0x9F && code != 0x85)) {
                    return true;
                }
            }
            return false;
        }

        // Why none of these from a site or a program is saved, or nothing.
        template <typename Texts = QJsonArray> static QString unfit(const Texts& texts)
        {
            for (const QJsonValue& one : texts) {
                const auto text = one.toString();
                if (text.size() > LONGEST) {
                    return QString("a text of more than %1 characters is not saved").arg(LONGEST);
                }
                if (leavesOut(text)) {
                    return "a text with a character that KeePassXC leaves out is not saved";
                }
                // The drawer names the login that a program asks for, and one
                // with {REF:P@T:Bank} gives the password of another.
                if (fillsIn(text)) {
                    return "a KeePassXC placeholder, such as {REF:...}, can only be saved in KeePassXC";
                }
            }
            return {};
        }

        static QString filled(const Entry* entry, const QString& text)
        {
            return entry->resolveMultiplePlaceholders(text);
        }

        // KeePassXC's own setting, "Hide this entry from the browser
        // extension", which its groups have too.
        static bool hidden(const Entry* entry)
        {
            const auto group = entry->group()->resolveCustomDataTriState("BrowserHideEntry");
            return group == Group::Enable
                   || (group == Group::Inherit && entry->customData()->value("BrowserHideEntry") == "true");
        }

        // KeePassXC counts a passkey's site as one, which is often above the one
        // that the password is for.
        static QStringList addresses(const Entry* entry)
        {
            auto all = entry->getAllUrls();
            all.removeOne(filled(entry, entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY)));
            return all;
        }

        static bool within(const QString& host, const QString& rpId)
        {
            return host == rpId || host.endsWith("." + rpId);
        }

        // The one entry of that user that a new one may go into. Some sites
        // name a passkey by a number of their own, so with none of that user it
        // is the only entry that the vault has for the site.
        template <typename Takes, typename Here>
        static Entry* only(const Database& db, const QString& name, Takes takes, Here here)
        {
            QList<Entry*> theirs, all;
            bool named = false;
            for (auto* entry : kept(db)) {
                if (hidden(entry) || !(here(entry) || takes(entry))) {
                    continue;
                }
                all.append(entry);
                if (!name.isEmpty() && filled(entry, entry->username()).compare(name, Qt::CaseInsensitive) == 0) {
                    named = true;
                    if (takes(entry)) {
                        theirs.append(entry);
                    }
                }
            }
            const auto& from = named ? theirs : all;
            return from.size() == 1 && takes(from.first()) ? from.first() : nullptr;
        }

        static bool isFor(const Entry* entry, const Site& page, const QString& rpId)
        {
            const auto urls = addresses(entry);
            return (entry->hasPasskey() || !entry->password().isEmpty())
                   && std::any_of(urls.begin(), urls.end(), [&](const QString& one) { return fits(one, page, rpId); });
        }

        static bool hasPasskeyFor(const Entry* entry, const Site& page)
        {
            return entry->hasPasskey() && addressed(entry->url()).scheme() == page.url.scheme()
                   && within(page.url.host(), entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY));
        }

        static Entry* loginToJoin(const Pending& asked, const QString& rpId, const QString& name)
        {
            const auto here = [&](const Entry* entry) { return isFor(entry, asked.site, rpId) || hasPasskeyFor(entry, asked.site); };
            const auto takes = [&](const Entry* entry) { return !entry->hasPasskey() && isFor(entry, asked.site, rpId); };
            return only(*asked.db, name, takes, here);
        }

        static Entry* passkeyToJoin(const Database& db, const Site& page, const QString& name)
        {
            const auto here = [&](const Entry* entry) { return isFor(entry, page, {}) || hasPasskeyFor(entry, page); };
            const auto takes = [&](const Entry* entry) { return entry->password().isEmpty() && hasPasskeyFor(entry, page); };
            return only(db, name, takes, here);
        }

        // Those for the very host first.
        static QList<Entry*> loginsFor(const Database& db, const Site& page)
        {
            QList<Entry*> exact, above;
            if (page.url.isEmpty()) {
                return exact;
            }
            for (auto* entry : db.rootGroup()->entriesRecursive()) {
                if (hidden(entry) || entry->isRecycled() || entry->password().isEmpty()) {
                    continue;
                }
                bool covered = false, same = false;
                for (const auto& address : addresses(entry)) {
                    if (covers(address, page)) {
                        covered = true;
                        same |= addressed(address).host() == page.url.host();
                    }
                }
                if (covered) {
                    (same ? exact : above).append(entry);
                }
            }
            return exact + above;
        }

        QJsonObject logins(const Site& page)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            Pending next;
            next.site = page;
            QString why;
            next.db = open(m_key, &why);
            if (!next.db) {
                return error(why);
            }
            QJsonArray accounts;
            for (const auto* entry : loginsFor(*next.db, page)) {
                accounts.append(named(entry, page));
            }
            m_pending = next;
            return {{"site", page.url.host()}, {"accounts", accounts}};
        }

        QJsonObject login(const QString& origin, const QString& id) const
        {
            if (!m_pending.db || m_pending.site.origin != origin) {
                return error("nothing was asked");
            }
            for (const auto* entry : loginsFor(*m_pending.db, m_pending.site)) {
                if (entry->uuidToHex() == id) {
                    return {{"login",
                             QJsonObject{{"name", filled(entry, entry->username())},
                                         {"password", filled(entry, entry->password())}}}};
                }
            }
            return error("that login is not for " + origin);
        }

        QJsonObject compare(const QJsonObject& asked) const
        {
            if (!m_key) {
                return error("the vault is locked");
            }
            const auto wrong = unfit({asked["name"], asked["password"]});
            if (!wrong.isEmpty()) {
                return error(wrong);
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto page = siteOf(asked);
            const auto name = asked["name"].toString();
            const auto every = loginsFor(*db, page);
            QList<Entry*> theirs;
            // To most sites Ada and ada are one: that of the very name first.
            for (const auto how : {Qt::CaseSensitive, Qt::CaseInsensitive}) {
                for (auto* entry : theirs.isEmpty() ? every : QList<Entry*>()) {
                    if (name.isEmpty() || filled(entry, entry->username()).compare(name, how) == 0) {
                        theirs.append(entry);
                    }
                }
            }
            for (const auto* entry : theirs) {
                if (filled(entry, entry->password()) == asked["password"].toString()) {
                    return {{"known", "same"}};
                }
            }
            // With no name typed, one of several cannot be told from the rest.
            if (theirs.isEmpty() || (name.isEmpty() && theirs.size() > 1)) {
                const auto* passkey = passkeyToJoin(*db, page, name);
                return passkey ? QJsonObject{{"known", "new"}, {"entry", named(passkey, page)}} : QJsonObject{{"known", "new"}};
            }
            return {{"known", "differs"}, {"entry", named(theirs.first(), page)}};
        }

        QJsonObject save(const QJsonObject& asked) const
        {
            const auto page = siteOf(asked);
            const auto password = asked["password"].toString();
            if (!m_key) {
                return error("the vault is locked");
            }
            if (page.url.isEmpty() || password.isEmpty()) {
                return error("there is nothing to save");
            }
            const auto unsaved = unfit({asked["name"], password});
            if (!unsaved.isEmpty()) {
                return error(unsaved);
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            // Only into the entry that was named to whoever pressed "save".
            const auto id = asked["id"].toString();
            const auto isIt = [&](const Entry* one) { return one && one->uuidToHex() == id; };
            Entry* entry = nullptr;
            bool joins = false;
            if (id.isEmpty()) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(db->rootGroup());
                entry->setTitle(page.url.host());
                entry->setUsername(asked["name"].toString());
                entry->setUrl(page.origin);
            } else {
                for (auto* one : loginsFor(*db, page)) {
                    entry = isIt(one) ? one : entry;
                }
                auto* passkey = passkeyToJoin(*db, page, asked["name"].toString());
                joins = !entry && isIt(passkey);
                entry = joins ? passkey : entry;
            }
            if (!entry) {
                return error("that login is not for " + page.url.host());
            }
            const auto before = entry->password();
            entry->beginUpdate();
            if (joins) {
                if (entry->title() == entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY) + " (Passkey)") {
                    entry->setTitle(page.url.host());
                }
                if (!asked["name"].toString().isEmpty()) {
                    entry->setUsername(asked["name"].toString());
                }
                // The passkey may be of a host above, where the password is not.
                const auto urls = addresses(entry);
                if (std::none_of(urls.begin(), urls.end(), [&](const QString& one) {
                        return covers(one, page) && addressed(one).host() == page.url.host();
                    })) {
                    entry->setUrl(page.origin);
                }
            }
            entry->setPassword(password);
            entry->endUpdate();
            const auto wrong = forgets(entry, before) ? FORGETS : write(*db);
            return wrong.isEmpty() ? QJsonObject{{"saved", true}} : error(wrong);
        }

        static bool forgets(const Entry* entry, const QString& password)
        {
            const auto& past = entry->historyItems();
            return !password.isEmpty() && password != entry->password()
                   && (past.isEmpty() || past.last()->password() != password);
        }

        // Since when the entry has had what it has now.
        template <typename Of> static qint64 since(const Entry* entry, Of of)
        {
            auto when = entry->timeInfo().lastModificationTime();
            const auto& before = entry->historyItems();
            for (auto one = before.crbegin(); one != before.crend() && of(*one) == of(entry); ++one) {
                when = (*one)->timeInfo().lastModificationTime();
            }
            return when.toSecsSinceEpoch();
        }

        // The texts as they are written: a title of {PASSWORD} would be the password.
        static QJsonObject described(const Entry* entry)
        {
            QJsonObject about{{"id", entry->uuidToHex()},
                              {"title", entry->title()},
                              {"name", entry->username()},
                              {"site", entry->url()},
                              {"changed", since(entry, [](const Entry* one) { return one->password(); })}};
            if (entry->password().isEmpty()) {
                about["bare"] = true;
            }
            if (entry->hasValidTotp()) {
                about["code"] = qint64(entry->totpSettings()->step);
            }
            if (entry->hasPasskey()) {
                about["passkey"] = since(
                    entry, [](const Entry* one) { return one->attributes()->value(Attr::KPEX_PASSKEY_CREDENTIAL_ID); });
            }
            return about;
        }

        static QList<Entry*> kept(const Database& db)
        {
            auto all = db.rootGroup()->entriesRecursive();
            all.erase(std::remove_if(all.begin(), all.end(), [](const Entry* one) { return one->isRecycled(); }), all.end());
            return all;
        }

        static Entry* byId(const Database& db, const QString& id)
        {
            for (auto* entry : kept(db)) {
                if (entry->uuidToHex() == id) {
                    return entry;
                }
            }
            return nullptr;
        }

        QSharedPointer<Database> opened(QString* why) const
        {
            if (!m_key) {
                *why = "the vault is locked";
                return nullptr;
            }
            return open(m_key, why);
        }

        QJsonObject list() const
        {
            QString why;
            const auto db = opened(&why);
            if (!db) {
                return error(why);
            }
            auto all = kept(*db);
            std::sort(all.begin(), all.end(), [](const Entry* a, const Entry* b) {
                const auto order = a->title().localeAwareCompare(b->title());
                return order ? order < 0 : a->uuid() < b->uuid();
            });
            QJsonArray entries;
            for (const auto* entry : all) {
                entries.append(described(entry));
            }
            return {{"entries", entries}};
        }

        // By its id, or by its whole title.
        QJsonObject look(const QString& asked)
        {
            m_pending = {};
            QString why;
            const auto db = opened(&why);
            if (!db) {
                return error(why);
            }
            QList<Entry*> found;
            for (auto* entry : kept(*db)) {
                if (entry->uuidToHex() == asked) {
                    found = {entry};
                    break;
                }
                if (entry->title().compare(asked, Qt::CaseInsensitive) == 0) {
                    found.append(entry);
                }
            }
            if (found.size() != 1) {
                return {{"matches", found.size()}};
            }
            m_pending.db = db;
            m_pending.looked = found.first()->uuid();
            return {{"entry", described(found.first())}};
        }

        QJsonObject give(const QString& id, const QString& field) const
        {
            const auto* entry = m_pending.db ? byId(*m_pending.db, id) : nullptr;
            if (!entry || entry->uuid() != m_pending.looked) {
                return error("nothing was asked");
            }
            if (field == "code" && entry->hasValidTotp()) {
                const auto step = entry->totpSettings()->step;
                const auto left = step - Clock::currentSecondsSinceEpoch() % step;
                return {{"given", entry->totp()}, {"left", qint64(left)}};
            }
            if (field == "username") {
                return {{"given", entry->username()}};
            }
            if (field == "password" && !entry->password().isEmpty()) {
                return {{"given", filled(entry, entry->password())}};
            }
            return error("that login has no " + field);
        }

        static QString generated()
        {
            return PasswordGenerator().generatePassword();
        }

        // What is not among the fields stays as it was.
        static void put(Entry* entry, const QJsonObject& fields)
        {
            const auto set = [&](const char* name, void (Entry::*to)(const QString&)) {
                if (fields.contains(name)) {
                    (entry->*to)(fields[name].toString());
                }
            };
            set("title", &Entry::setTitle);
            set("name", &Entry::setUsername);
            set("site", &Entry::setUrl);
            set("password", &Entry::setPassword);
            if (fields["generate"].toBool()) {
                entry->setPassword(generated());
            }
        }

        QJsonObject done(Database& db) const
        {
            const auto wrong = write(db);
            return wrong.isEmpty() ? QJsonObject{{"done", true}} : error(wrong);
        }

        QJsonObject add(const QJsonObject& fields) const
        {
            QString why;
            const auto db = opened(&why);
            if (!db) {
                return error(why);
            }
            if (fields["title"].toString().isEmpty()) {
                return error("a login needs a name");
            }
            const auto wrong = unfit(fields);
            if (!wrong.isEmpty()) {
                return error(wrong);
            }
            auto* entry = new Entry();
            entry->setUuid(QUuid::createUuid());
            entry->setGroup(db->rootGroup());
            put(entry, fields);
            return done(*db);
        }

        QJsonObject change(const QString& id, const QJsonObject& fields) const
        {
            QString why;
            const auto db = opened(&why);
            if (!db) {
                return error(why);
            }
            auto* entry = byId(*db, id);
            if (!entry) {
                return error("that login is not there any more");
            }
            if (fields.contains("title") && fields["title"].toString().isEmpty()) {
                return error("a login needs a name");
            }
            const auto wrong = unfit(fields);
            if (!wrong.isEmpty()) {
                return error(wrong);
            }
            const auto before = entry->password();
            entry->beginUpdate();
            put(entry, fields);
            entry->endUpdate();
            return forgets(entry, before) ? error(FORGETS) : done(*db);
        }

        QJsonObject remove(const QString& id) const
        {
            QString why;
            const auto db = opened(&why);
            if (!db) {
                return error(why);
            }
            auto* entry = byId(*db, id);
            if (!entry) {
                return error("that login is not there any more");
            }
            // KeePassXC deletes for good when there is no bin.
            if (!db->metadata()->recycleBinEnabled()) {
                return error("the vault's recycle bin is off, so the login would be gone for good. Turn it on in KeePassXC");
            }
            db->recycleEntry(entry);
            return done(*db);
        }

        QString write(Database& db) const
        {
            return VaultFile::write(db, m_vault);
        }

        Entry* pick(const QString& credential) const
        {
            for (auto* entry : m_pending.db->rootGroup()->entriesRecursive()) {
                if (entry->hasPasskey() && passkeyUtils()->getCredentialIdFromEntry(entry) == credential) {
                    return entry;
                }
            }
            return nullptr;
        }

        QJsonObject finish(const QString& credential, const QString& joins)
        {
            if (!m_pending.db) {
                return error("nothing was asked");
            }
            if (m_pending.create) {
                return make(credential, joins);
            }
            const auto* entry = pick(credential);
            if (!entry || !usable(entry, m_pending.options["rpId"].toString())) {
                return refused(ERROR_KEEPASS_NO_LOGINS_FOUND);
            }
            const auto* fields = entry->attributes();
            const auto flag = [&](const QString& name) {
                return !fields->hasKey(name) || fields->value(name) == "1" || fields->value(name) == "true";
            };
            const auto response =
                BrowserPasskeys::instance()->buildGetPublicKeyCredential(m_pending.options,
                                                                         credential,
                                                                         fields->value(Attr::KPEX_PASSKEY_USER_HANDLE),
                                                                         fields->value(Attr::KPEX_PASSKEY_PRIVATE_KEY_PEM),
                                                                         flag(Attr::KPEX_PASSKEY_FLAG_BE),
                                                                         flag(Attr::KPEX_PASSKEY_FLAG_BS));
            return response.isEmpty() ? error("the passkey did not sign") : QJsonObject{{"response", response}};
        }

        // KeePassXC writes a coordinate that begins with a zero byte one byte
        // short, and sites refuse that key: about one ES256 key in 128.
        static bool cutShort(const PublicKeyCredential& made)
        {
            const auto response = made.response["response"].toObject();
            const auto ends = browserMessageBuilder()->getArrayFromBase64(response["publicKey"].toString()).right(64);
            return response["publicKeyAlgorithm"].toInt() == WebAuthnAlgorithms::ES256 && ends.size() == 64
                   && (ends[0] == '\0' || ends[32] == '\0');
        }

        QJsonObject make(const QString& replaced, const QString& joins)
        {
            auto made = BrowserPasskeys::instance()->buildRegisterPublicKeyCredential(m_pending.options);
            while (cutShort(made)) {
                made = BrowserPasskeys::instance()->buildRegisterPublicKeyCredential(m_pending.options);
            }
            if (made.key.isEmpty() || made.response.isEmpty()) {
                return error("the passkey was not made");
            }
            // Another program may have saved the vault since it was asked for.
            QString why;
            m_pending.db = open(m_key, &why);
            if (!m_pending.db) {
                return error("the vault was not opened again: " + why);
            }
            const auto user = m_pending.options["user"].toObject();
            const auto rpId = m_pending.options["rp"].toObject()["id"].toString();
            auto* entry = replaced.isEmpty() ? loginToJoin(m_pending, rpId, user["name"].toString()) : pick(replaced);
            // Only into the login that was named to whoever approved it.
            if (entry && replaced.isEmpty() && (entry->uuidToHex() != joins || filled(entry, entry->username()) != m_pending.user)) {
                entry = nullptr;
            }
            if (!entry) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(m_pending.db->rootGroup());
                entry->setTitle(rpId + " (Passkey)");
                entry->setUsername(user["name"].toString());
                entry->setUrl(m_pending.site.origin);
            }
            entry->beginUpdate();
            auto* fields = entry->attributes();
            fields->set(Attr::KPEX_PASSKEY_USERNAME, user["name"].toString());
            fields->set(Attr::KPEX_PASSKEY_CREDENTIAL_ID, made.credentialId, true);
            fields->set(Attr::KPEX_PASSKEY_PRIVATE_KEY_PEM, made.key, true);
            fields->set(Attr::KPEX_PASSKEY_RELYING_PARTY, rpId);
            fields->set(Attr::KPEX_PASSKEY_USER_HANDLE, user["id"].toString(), true);
            fields->set(Attr::KPEX_PASSKEY_FLAG_BE, "1");
            fields->set(Attr::KPEX_PASSKEY_FLAG_BS, "1");
            entry->endUpdate();

            const auto wrong = write(*m_pending.db);
            return wrong.isEmpty() ? QJsonObject{{"response", made.response}} : error(wrong);
        }

        QString m_vault;
        QSharedPointer<CompositeKey> m_key, m_before, m_copied;
        Pending m_pending;
    };
} // namespace

int main(int argc, char** argv)
{
    if (argc != 2) {
        std::cerr << "webxy-vault-core is started by webxy-vaultd: webxy-vault-core VAULT\n";
        return 2;
    }
    if (!Crypto::init()) {
        std::cerr << "webxy-vault-core: " << Crypto::errorString().toStdString() << "\n";
        return 1;
    }
    QCoreApplication app(argc, argv);
    // No core dumps, and no other program of this user may read this memory.
    Bootstrap::bootstrap();

    Core core(QString::fromLocal8Bit(argv[1]));
    std::string line;
    while (std::getline(std::cin, line)) {
        const auto asked = QJsonDocument::fromJson(QByteArray::fromStdString(line)).object();
        const auto said = QJsonDocument(core.answer(asked)).toJson(QJsonDocument::Compact);
        std::cout << said.constData() << std::endl;
    }
    return 0;
}
