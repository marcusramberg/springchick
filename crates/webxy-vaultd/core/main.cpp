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
#include "core/Group.h"
#include "core/Metadata.h"
#include "core/PasswordGenerator.h"
#include "core/Totp.h"
#include "core/UrlTools.h"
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
                const auto done = finish(asked["credential"].toString());
                m_pending = {};
                return done;
            }
            if (op == "logins") {
                return logins(asked["origin"].toString());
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
            return error("unknown request");
        }

    private:
        struct Pending
        {
            QSharedPointer<Database> db;
            bool create = false;
            QString origin;
            QJsonObject options;
            QUuid looked;
            QUuid joins;
        };

        QSharedPointer<Database> open(const QSharedPointer<CompositeKey>& key, QString* why) const
        {
            auto db = QSharedPointer<Database>::create();
            return db->open(m_vault, key, why) ? db : nullptr;
        }

        QJsonObject unlock(const QString& password)
        {
            auto key = QSharedPointer<CompositeKey>::create();
            key->addKey(QSharedPointer<PasswordKey>::create(password));
            if (!QFileInfo::exists(m_vault)) {
                return error("there is no vault at " + m_vault);
            }
            QString why;
            const auto db = open(key, &why);
            if (!db) {
                return {{"wrong", why}};
            }
            m_key = key;
            return {{"ok", true}, {"pin", !pinOf(*db).isEmpty()}};
        }

        // A vault that is synced holds a PIN for each device.
        static QString pinName()
        {
            // Not QSysInfo::machineUniqueId(): nixpkgs' Qt says that there is none.
            QFile file("/etc/machine-id");
            const auto device = file.open(QIODevice::ReadOnly) ? file.readAll().trimmed() : QByteArray();
            if (device.isEmpty()) {
                return {};
            }
            const auto hash = QCryptographicHash::hash("webxy-vault pin " + device, QCryptographicHash::Sha256);
            return "webxy-vault pin " + hash.toHex().left(32);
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
            return entry->hasPasskey() && !entry->isRecycled()
                   && entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY) == rpId;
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
            next.origin = asked["origin"].toString();
            if (!passkeyUtils()->isOriginAllowedWithLocalhost(true, next.origin)
                || next.origin.startsWith("file:")) {
                return refused(ERROR_PASSKEYS_ORIGIN_NOT_ALLOWED);
            }
            const auto publicKey = asked["publicKey"].toObject();
            const auto code =
                next.create ? browserPasskeysClient()->getCredentialCreationOptions(publicKey, next.origin, &next.options)
                            : browserPasskeysClient()->getAssertionOptions(publicKey, next.origin, &next.options);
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
            if (next.create && fillsIn(user["name"].toString())) {
                return notTaken();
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
                    accounts.append(QJsonObject{{"id", id}, {"name", passkeyUtils()->getUsernameFromEntry(entry)}, {"title", entry->title()}});
                }
            }
            m_pending = next;
            QJsonObject found{{"site", rpId}, {"accounts", accounts}};
            if (next.create) {
                found["name"] = user["name"].toString();
                const auto* login = accounts.isEmpty() ? loginToJoin(next, rpId, user["name"].toString()) : nullptr;
                if (login) {
                    m_pending.joins = login->uuid();
                    found["joins"] = login->title();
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
        static bool covers(const QString& address, const QUrl& page)
        {
            const auto at = addressed(address);
            const auto port = [](const QUrl& url) { return url.port(url.scheme() == "https" ? 443 : 80); };
            const auto host = at.host();
            if (host.isEmpty() || at.scheme() != page.scheme() || port(at) != port(page)) {
                return false;
            }
            if (host == page.host()) {
                return true;
            }
            // Of the page's host: asked of "github.io" itself, KeePassXC says "io".
            const auto suffix = urlTools()->getTopLevelDomainFromUrl(page.host());
            return host.endsWith("." + suffix) && page.host().endsWith("." + host);
        }

        // KeePassXC drops these as it writes (stripInvalidXml10Chars), which can
        // make a placeholder of what was none.
        static bool isDropped(const QString& text, int at)
        {
            const auto one = text[at];
            if (one.isSurrogate()) {
                const bool pair = one.isHighSurrogate() ? at + 1 < text.size() && text[at + 1].isLowSurrogate()
                                                        : at > 0 && text[at - 1].isHighSurrogate();
                return !pair;
            }
            const bool control = one.category() == QChar::Other_Control;
            return one.unicode() > 0xFFFD || (control && one != '\t' && one != '\n' && one != '\r');
        }

        // KeePassXC fills in {REF:P@T:Bank} with the password of "Bank", in any
        // braces it is within, and 2.7.12 takes one from a site.
        static bool fillsIn(const QString& text)
        {
            using Type = Entry::PlaceholderType;
            QList<int> opened;
            for (int at = 0; at < text.size(); ++at) {
                if (isDropped(text, at)) {
                    return true;
                }
                if (text[at] == '{') {
                    opened.append(at);
                } else if (text[at] == '}' && !opened.isEmpty()) {
                    const auto from = opened.takeLast();
                    const auto type = Entry().placeholderType(text.mid(from, at - from + 1));
                    if (type != Type::NotPlaceholder && type != Type::Unknown) {
                        return true;
                    }
                }
            }
            return EntryAttributes::matchReference(text).hasMatch();
        }

        static QJsonObject notTaken()
        {
            return error("the site gave a KeePassXC placeholder, such as {REF:...}, which is not saved");
        }

        static QString filled(const Entry* entry, const QString& text)
        {
            return entry->resolveMultiplePlaceholders(text);
        }

        static QUrl page(const QString& origin)
        {
            const QUrl url(origin);
            const bool web = url.scheme() == "https" || url.scheme() == "http";
            return web && !url.host().isEmpty() ? url : QUrl();
        }

        // KeePassXC's own setting, "Hide this entry from the browser extension".
        static bool hidden(const Entry* entry)
        {
            return entry->customData()->value("BrowserHideEntry") == "true";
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

        // The one entry of that user that fits, and none where several do.
        template <typename Fits> static Entry* only(const Database& db, const QString& name, Fits fits)
        {
            Entry* found = nullptr;
            for (auto* entry : kept(db)) {
                const bool named = filled(entry, entry->username()).compare(name, Qt::CaseInsensitive) == 0;
                if (name.isEmpty() || !named || hidden(entry) || !fits(entry)) {
                    continue;
                }
                if (found) {
                    return nullptr;
                }
                found = entry;
            }
            return found;
        }

        static Entry* loginToJoin(const Pending& asked, const QString& rpId, const QString& name)
        {
            const auto site = page(asked.origin);
            return only(*asked.db, name, [&](const Entry* entry) {
                const auto urls = addresses(entry);
                return !entry->hasPasskey() && !entry->password().isEmpty()
                       && std::any_of(urls.begin(), urls.end(), [&](const QString& address) {
                              const auto at = addressed(address);
                              return covers(address, site) || (at.scheme() == site.scheme() && within(at.host(), rpId));
                          });
            });
        }

        static Entry* passkeyToJoin(const Database& db, const QUrl& site, const QString& name)
        {
            return only(db, name, [&](const Entry* entry) {
                return entry->hasPasskey() && entry->password().isEmpty()
                       && addressed(entry->url()).scheme() == site.scheme()
                       && within(site.host(), entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY));
            });
        }

        // Those for the very host first.
        static QList<Entry*> loginsFor(const Database& db, const QUrl& page)
        {
            QList<Entry*> exact, above;
            if (page.isEmpty()) {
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
                        same |= addressed(address).host() == page.host();
                    }
                }
                if (covered) {
                    (same ? exact : above).append(entry);
                }
            }
            return exact + above;
        }

        QJsonObject logins(const QString& origin)
        {
            m_pending = {};
            if (!m_key) {
                return error("the vault is locked");
            }
            Pending next;
            next.origin = origin;
            QString why;
            next.db = open(m_key, &why);
            if (!next.db) {
                return error(why);
            }
            QJsonArray accounts;
            for (const auto* entry : loginsFor(*next.db, page(origin))) {
                accounts.append(QJsonObject{
                    {"id", entry->uuidToHex()}, {"name", filled(entry, entry->username())}, {"title", filled(entry, entry->title())}});
            }
            m_pending = next;
            return {{"site", page(origin).host()}, {"accounts", accounts}};
        }

        QJsonObject login(const QString& origin, const QString& id) const
        {
            if (!m_pending.db || m_pending.origin != origin) {
                return error("nothing was asked");
            }
            for (const auto* entry : loginsFor(*m_pending.db, page(origin))) {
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
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto name = asked["name"].toString();
            if (fillsIn(name) || fillsIn(asked["password"].toString())) {
                return notTaken();
            }
            QList<Entry*> named;
            for (auto* entry : loginsFor(*db, page(asked["origin"].toString()))) {
                if (!name.isEmpty() && filled(entry, entry->username()) != name) {
                    continue;
                }
                if (filled(entry, entry->password()) == asked["password"].toString()) {
                    return {{"known", "same"}};
                }
                named.append(entry);
            }
            // With no name typed, one of several cannot be told from the rest.
            if (named.isEmpty() || (name.isEmpty() && named.size() > 1)) {
                return {{"known", "new"}, {"joins", passkeyToJoin(*db, page(asked["origin"].toString()), name) != nullptr}};
            }
            const auto* entry = named.first();
            return {{"known", "differs"}, {"id", entry->uuidToHex()}, {"name", filled(entry, entry->username())}};
        }

        QJsonObject save(const QJsonObject& asked) const
        {
            const auto site = page(asked["origin"].toString());
            const auto password = asked["password"].toString();
            if (!m_key) {
                return error("the vault is locked");
            }
            if (site.isEmpty() || password.isEmpty()) {
                return error("there is nothing to save");
            }
            if (fillsIn(asked["name"].toString()) || fillsIn(password)) {
                return notTaken();
            }
            QString why;
            const auto db = open(m_key, &why);
            if (!db) {
                return error(why);
            }
            const auto id = asked["id"].toString();
            auto* joined = id.isEmpty() ? passkeyToJoin(*db, site, asked["name"].toString()) : nullptr;
            auto* entry = joined;
            if (!joined && id.isEmpty()) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(db->rootGroup());
                entry->setTitle(site.host());
                entry->setUsername(asked["name"].toString());
                entry->setUrl(asked["origin"].toString());
            } else if (!joined) {
                for (auto* one : loginsFor(*db, site)) {
                    entry = one->uuidToHex() == id ? one : entry;
                }
            }
            if (!entry) {
                return error("that login is not for " + site.host());
            }
            entry->beginUpdate();
            if (joined) {
                if (entry->title() == entry->attributes()->value(Attr::KPEX_PASSKEY_RELYING_PARTY) + " (Passkey)") {
                    entry->setTitle(site.host());
                }
                // The passkey may be of a host above, where the password is not.
                const auto urls = addresses(entry);
                if (std::none_of(urls.begin(), urls.end(), [&](const QString& one) {
                        return covers(one, site) && addressed(one).host() == site.host();
                    })) {
                    entry->setUrl(asked["origin"].toString());
                }
            }
            entry->setPassword(password);
            entry->endUpdate();
            const auto wrong = write(*db);
            return wrong.isEmpty() ? QJsonObject{{"saved", true}} : error(wrong);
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

        // A program could have its own login approved, and be given another's password in it.
        static bool fillsIn(const QJsonObject& fields)
        {
            return std::any_of(fields.begin(), fields.end(), [](const QJsonValue& one) { return fillsIn(one.toString()); });
        }

        static QJsonObject notKept()
        {
            return error("{REF:...} and KeePassXC's other placeholders are not taken here");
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
            if (fillsIn(fields)) {
                return notKept();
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
            if (fillsIn(fields)) {
                return notKept();
            }
            const auto before = entry->password();
            entry->beginUpdate();
            put(entry, fields);
            entry->endUpdate();
            const auto& history = entry->historyItems();
            if (entry->password() != before && (history.isEmpty() || history.last()->password() != before)) {
                return error("the vault's settings keep no history, so the old password would be lost");
            }
            return done(*db);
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

        // Empty when it is saved. The vault as it was stays beside it.
        QString write(Database& db) const
        {
            QString why;
            const QFileInfo file(m_vault);
            const bool saved = db.save(Database::Atomic, file.path() + "/" + file.completeBaseName() + ".old.kdbx", &why);
            return saved ? QString() : "the vault was not saved: " + why;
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

        QJsonObject finish(const QString& credential)
        {
            if (!m_pending.db) {
                return error("nothing was asked");
            }
            if (m_pending.create) {
                return make(credential);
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

        // KeePassXC leaves out a zero that a coordinate of an ES256 key begins
        // with, and a site refuses that key. The key's own form ends with both.
        static bool cutShort(const PublicKeyCredential& made)
        {
            const auto response = made.response["response"].toObject();
            const auto ends = browserMessageBuilder()->getArrayFromBase64(response["publicKey"].toString()).right(64);
            return response["publicKeyAlgorithm"].toInt() == WebAuthnAlgorithms::ES256 && ends.size() == 64
                   && (ends[0] == '\0' || ends[32] == '\0');
        }

        QJsonObject make(const QString& replaced)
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
            if (entry && replaced.isEmpty() && entry->uuid() != m_pending.joins) {
                entry = nullptr;
            }
            if (!entry) {
                entry = new Entry();
                entry->setUuid(QUuid::createUuid());
                entry->setGroup(m_pending.db->rootGroup());
                entry->setTitle(rpId + " (Passkey)");
                entry->setUsername(user["name"].toString());
                entry->setUrl(m_pending.origin);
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
        QSharedPointer<CompositeKey> m_key;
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
