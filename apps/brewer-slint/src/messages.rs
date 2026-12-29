// Russian messages form the wire format used by the Windows service.
// Keep {} placeholders in order. Never translate user-assigned profile names.
pub const MESSAGES: &[(&str, &str)] = &[
    (
        "Перед изменением службы отключите VPN и блокировку трафика",
        "Disconnect VPN and release the kill switch before changing the service",
    ),
    (
        "Служба не подтвердила запуск нужной версии",
        "The service did not confirm the expected version",
    ),
    (
        "Не удалось дождаться установщика службы",
        "Could not wait for the service installer",
    ),
    (
        "Не удалось проверить результат установки",
        "Could not verify the installation result",
    ),
    ("Россия · Белый (Базовый)", "Russia · bypass (basic)"),
    (
        "Крупные сервисы РФ и российские IP (MetaCubeX)",
        "Major Russian services and IP ranges (MetaCubeX)",
    ),
    (
        "Россия · Белый (Полный .ru/.рф)",
        "Russia · bypass (.ru/.рф)",
    ),
    (
        "Все домены .ru/.рф/.su, госсайты, крупные сервисы и IP РФ",
        ".ru, .рф and .su domains, government sites, major services and Russian IP ranges",
    ),
    (
        "Россия · Чёрный (Популярные сервисы)",
        "Russia · VPN (popular services)",
    ),
    (
        "YouTube, Discord, AI, Instagram, X и заблокированные сервисы (itdoginfo)",
        "YouTube, Discord, AI, Instagram, X and restricted services (itdoginfo)",
    ),
    (
        "Россия · Чёрный (Полный реестр)",
        "Russia · VPN (full registry)",
    ),
    (
        "Полный список заблокированных доменов в РФ (Antifilter)",
        "Full Russian blocked-domain registry (Antifilter)",
    ),
    ("Китай · Белый (Базовый)", "China · bypass (basic)"),
    (
        "Китайские сервисы, домены .cn и IP Китая (MetaCubeX)",
        "Chinese services, .cn domains and IP ranges (MetaCubeX)",
    ),
    ("Китай · Чёрный (GFW)", "China · VPN (GFW)"),
    (
        "Заблокированные в Китае ресурсы (GFW list)",
        "Sites restricted in China (GFW list)",
    ),
    (
        "Китай · Чёрный (Весь зарубежный !CN)",
        "China · VPN (international)",
    ),
    (
        "Все не-китайские домены (geolocation-!cn)",
        "All non-Chinese domains (geolocation-!cn)",
    ),
    ("Иран · Белый (Базовый)", "Iran · bypass (basic)"),
    (
        "Иранские сервисы и IP-подсети Ирана (MetaCubeX)",
        "Iranian services and IP ranges (MetaCubeX)",
    ),
    ("Иран · Белый (Расширенный)", "Iran · bypass (extended)"),
    (
        "Гос-сайты, банки, внутренние домены Ирана и IP IR",
        "Iranian government, banking, domestic domains and IP ranges",
    ),
    (
        "Иран · Чёрный (Соцсети и связь)",
        "Iran · VPN (social and messaging)",
    ),
    (
        "Соцсети, мессенджеры и коммуникации (MetaCubeX)",
        "Social networks, messaging and communication (MetaCubeX)",
    ),
    (
        "Иран · Чёрный (AI, медиа и игры)",
        "Iran · VPN (AI, media and games)",
    ),
    (
        "Нейросети, медиа-платформы и развлечения",
        "AI services, media platforms and entertainment",
    ),
    (
        "Европа · Белый (DE/NL/FR/GB IP)",
        "Europe · bypass (DE/NL/FR/GB)",
    ),
    (
        "IP-адреса Германии, Нидерландов, Франции и Великобритании",
        "German, Dutch, French and UK IP ranges",
    ),
    (
        "Европа · Чёрный (AI и Стриминг)",
        "Europe · VPN (AI and streaming)",
    ),
    (
        "OpenAI, AI-сервисы, Netflix, Spotify, Disney+, Hulu",
        "OpenAI, AI services, Netflix, Spotify, Disney+, Hulu",
    ),
    (
        "Европа · Чёрный (Трекеры и Медиа)",
        "Europe · VPN (trackers and media)",
    ),
    (
        "Публичные трекеры, медиа и BBC",
        "Public trackers, media and BBC",
    ),
    (
        "Домены и IP-сети Telegram",
        "Telegram domains and IP ranges",
    ),
    ("Домены и CDN YouTube", "YouTube domains and CDN"),
    ("Пользовательский URL-список", "Custom URL list"),
    ("Сначала загрузите список «{}»", "Download “{}” first"),
    ("Неизвестный список доменов: {}", "Unknown domain list: {}"),
    (
        "Укажите название пользовательского списка",
        "Enter a name for the custom list",
    ),
    ("Некорректный URL списка", "Invalid list URL"),
    (
        "URL списка должен использовать HTTP или HTTPS",
        "Use an HTTP or HTTPS URL for the list",
    ),
    (
        "Список используется в группе. Сначала уберите его из правил",
        "Remove this list from its routing groups first",
    ),
    ("Неизвестный список доменов", "Unknown domain list"),
    (
        "Не удалось загрузить список «{}»",
        "Could not download “{}”",
    ),
    ("Список слишком большой", "List exceeds the size limit"),
    (
        "Не удалось объединить списки доменов",
        "Could not merge domain lists",
    ),
    (
        "Не удалось объединить списки IP-адресов",
        "Could not merge IP lists",
    ),
    (
        "Список должен быть в кодировке UTF-8",
        "The list must be UTF-8 encoded",
    ),
    (
        "Список не похож ни на JSON sing-box, ни на текстовый список доменов",
        "Expected sing-box JSON or a plain domain list",
    ),
    (
        "Не удалось подготовить JSON списка доменов",
        "Could not prepare domain list JSON",
    ),
    (
        "Список не похож ни на JSON sing-box, ни на текстовый список IP/CIDR",
        "Expected sing-box JSON or a plain IP/CIDR list",
    ),
    (
        "Не удалось подготовить JSON списка IP-адресов",
        "Could not prepare IP list JSON",
    ),
    (
        "Не удалось прочитать список доменов sing-box",
        "Could not read the sing-box domain list",
    ),
    (
        "Список доменов имеет неподдерживаемый формат",
        "Unsupported domain list format",
    ),
    (
        "Не удалось прочитать список IP-адресов sing-box",
        "Could not read the sing-box IP list",
    ),
    (
        "Список IP-адресов имеет неподдерживаемый формат",
        "Unsupported IP list format",
    ),
    (
        "Укажите порт от 1 до 65535",
        "Enter a port between 1 and 65535",
    ),
    (
        "У каждой группы должно быть название",
        "Every group needs a name",
    ),
    (
        "Идентификаторы групп должны быть уникальными",
        "Group IDs must be unique",
    ),
    (
        "Добавьте домен, приложение или список в группу «{}»",
        "Add a domain, application or list to “{}”",
    ),
    (
        "Выберите профиль для группы",
        "Choose a profile for this group",
    ),
    ("Неожиданный ответ службы", "Unexpected service response"),
    ("BREWER-E завершает работу", "BREWER-E is shutting down"),
    ("Подключение отменено", "Connection canceled"),
    (
        "Для TUN установите службу BREWER-E или запустите от имени администратора",
        "Install the BREWER-E service or run as administrator to use TUN",
    ),
    (
        "Выберите профиль или настройте группу маршрутизации",
        "Select a profile or set up a routing group",
    ),
    (
        "Неожиданный ответ службы при запуске",
        "Unexpected service response during startup",
    ),
    (
        "Неожиданный ответ службы при остановке",
        "Unexpected service response during shutdown",
    ),
    (
        "Ошибка задачи установки службы",
        "Service installation task failed",
    ),
    (
        "Ваша точка скрыта и автоопределение местоположения отключено.",
        "Your location is hidden and automatic location lookup is off.",
    ),
    (
        "Серверы определяются. Ваша исходная точка определится после отключения (чтобы не перепутать с IP VPN).",
        "Looking up servers. Your location will be checked after disconnecting to avoid using the VPN address.",
    ),
    (
        "Не удалось определить ваш город: {}",
        "Could not determine your city: {}",
    ),
    (
        "Ошибка задачи удаления службы",
        "Service removal task failed",
    ),
    (
        "Отключитесь перед изменением маршрутов",
        "Disconnect before changing routes",
    ),
    ("Белый список (обход)", "Bypass list"),
    (
        "Выберите VPN-профиль для работы чёрного списка",
        "Select a VPN profile for VPN-only lists",
    ),
    ("Чёрный список (через VPN)", "VPN list"),
    (
        "Не удалось создать HTTP-клиент",
        "Could not create HTTP client",
    ),
    (
        "В цепочке должно быть 2–3 разных профиля",
        "A chain needs 2–3 distinct profiles",
    ),
    (
        "Не удалось открыть состояние BREWER-E",
        "Could not open BREWER-E state",
    ),
    (
        "Не удалось проверить порт локального прокси",
        "Could not check the local proxy port",
    ),
    (
        "Не удалось выделить свободный порт локального прокси",
        "No free local proxy port",
    ),
    (
        "Не удалось выделить порт локального API",
        "No free local API port",
    ),
    (
        "Не удалось открыть ветку автозапуска Windows",
        "Could not open Windows startup settings",
    ),
    (
        "Не удалось определить путь к BREWER-E",
        "Could not find BREWER-E",
    ),
    (
        "Не удалось включить автозапуск Windows",
        "Could not enable Windows startup",
    ),
    (
        "Файл brewer-daemon.exe не найден рядом с BREWER-E",
        "brewer-daemon.exe must be next to BREWER-E",
    ),
    (
        "Операция со службой отменена пользователем",
        "Service operation canceled",
    ),
    (
        "Не удалось запустить установщик службы BREWER-E",
        "Could not launch the BREWER-E service installer",
    ),
    (
        "Установщик службы завершился с кодом {}",
        "Service installer exited with code {}",
    ),
    (
        "Служба BREWER-E доступна только в Windows",
        "BREWER-E service is available only on Windows",
    ),
    (
        "Уже выполняется проверка профилей",
        "Profile test already running",
    ),
    ("Проверка профиля отменена", "Profile test canceled"),
    ("Добавьте профили для проверки", "Add profiles to test"),
    (
        "Не удалось выделить локальный порт для проверки",
        "No free local port for testing",
    ),
    ("Тестовый тайм-аут", "Test timed out"),
    ("Ошибка одиночного теста", "Profile test failed"),
    (
        "Вставьте ссылку или список профилей",
        "Paste a profile link or list",
    ),
    (
        "Список профилей слишком большой",
        "Profile list exceeds the size limit",
    ),
    ("Подписка", "Subscription"),
    ("Подписка не найдена", "Subscription not found"),
    ("Некорректный адрес подписки", "Invalid subscription URL"),
    ("Подписка была удалена", "Subscription was removed"),
    (
        "Профиль используется в группе. Сначала измените маршрут группы",
        "Change the route of the group using this profile first",
    ),
    (
        "Сервис геолокации недоступен",
        "Location service unavailable",
    ),
    (
        "Сервис геолокации вернул непонятный ответ",
        "Invalid location service response",
    ),
    (
        "Сервис геолокации не нашёл этот IP",
        "Location service could not find this IP",
    ),
    ("Сервис не вернул широту", "Missing latitude in response"),
    ("Сервис не вернул долготу", "Missing longitude in response"),
    (
        "Не удалось определить ваше местоположение",
        "Could not determine your location",
    ),
    ("Ваша точка", "Your location"),
    (
        "Не удалось скачать подписку",
        "Could not download subscription",
    ),
    ("Подписка больше 4 МБ", "Subscription exceeds 4 MB"),
    (
        "Не удалось прочитать подписку",
        "Could not read subscription",
    ),
    (
        "Подписка должна быть в кодировке UTF-8",
        "Subscription must use UTF-8",
    ),
    ("Профиль не найден", "Profile not found"),
    (
        "Координаты должны быть в пределах ±90° и ±180°",
        "Coordinates must be within ±90° and ±180°",
    ),
    (
        "Поиск адреса сервера занял слишком много времени",
        "Server address lookup timed out",
    ),
    (
        "Не удалось определить IP сервера",
        "Could not resolve server IP",
    ),
    (
        "У сервера нет публичного IP для геолокации",
        "Server has no public IP for location lookup",
    ),
    (
        "TUN уже использует сетевой адаптер «{}». Отключите этот VPN или выберите режим «Локальный прокси».",
        "Adapter “{}” is already using TUN. Disconnect that VPN or use Local proxy.",
    ),
    (
        "Не удалось проверить активные маршруты Windows",
        "Could not inspect Windows routes",
    ),
    (
        "Вставьте данные подписки объёмом до 8 МБ",
        "Subscription must be 8 MB or less",
    ),
    (
        "Ожидаются ссылки или список outbounds sing-box",
        "Expected links or a sing-box outbounds list",
    ),
    (
        "Не удалось прочитать JSON подписки",
        "Could not parse subscription JSON",
    ),
    (
        "Ожидается список outbounds sing-box",
        "Expected a sing-box outbounds list",
    ),
    ("Данные не содержат подключений", "No connections found"),
    ("Запись {} — {}", "Entry {} — {}"),
    (
        "Некорректный адрес или порт сервера",
        "Invalid server address or port",
    ),
    ("Некорректные данные подключения", "Invalid connection data"),
    (
        "Отсутствуют данные авторизации",
        "Authentication data missing",
    ),
    ("Протокол не поддерживается", "Unsupported protocol"),
    (
        "Транспорт или его параметры не поддерживаются",
        "Unsupported transport or options",
    ),
    (
        "Импорт системных параметров и путей к файлам запрещён",
        "Importing system settings and file paths is disabled",
    ),
    (
        "Для выбранного маршрута требуется Xray",
        "This route requires Xray",
    ),
    ("Профиль маршрута не найден", "Route profile not found"),
    ("Выберите подключение", "Select a connection"),
    (
        "Цепочка должна содержать 2–3 разных подключения; UDP допустим на первом узле",
        "A chain needs 2–3 distinct connections. UDP is supported on the first hop",
    ),
    (
        "В правиле маршрута указан некорректный домен",
        "Invalid route domain",
    ),
    (
        "В правиле маршрута указан некорректный путь к приложению",
        "Invalid application path in route",
    ),
    (
        "Укажите ненулевой порт локального прокси",
        "Local proxy port cannot be zero",
    ),
    (
        "Не удалось выделить порт локального моста",
        "Could not allocate a local bridge port",
    ),
    ("Напрямую", "Direct"),
    (
        "Не удалось сериализовать IPC-сообщение",
        "Could not serialize IPC message",
    ),
    (
        "IPC-сообщение превышает допустимый размер",
        "IPC message too large",
    ),
    (
        "Некорректный размер IPC-сообщения",
        "Invalid IPC message size",
    ),
    (
        "Не удалось прочитать IPC-сообщение",
        "Could not read IPC message",
    ),
    (
        "Истекло время подключения к службе BREWER-E",
        "Connection to BREWER-E service timed out",
    ),
    (
        "Служба BREWER-E поддерживается только в Windows",
        "BREWER-E service requires Windows",
    ),
    (
        "Неавторизованный клиент IPC (SID не совпадает)",
        "Unauthorized IPC client (SID mismatch)",
    ),
    (
        "Не удалось создать клиент Clash API",
        "Could not create Clash API client",
    ),
    ("Clash API недоступен", "Clash API unavailable"),
    ("Clash API вернул ошибку", "Clash API returned an error"),
    ("Некорректный ответ Clash API", "Invalid Clash API response"),
    (
        "Не удалось переключить профиль на лету",
        "Could not switch profiles while connected",
    ),
    (
        "Ядро отклонило переключение профиля",
        "Engine rejected profile switch",
    ),
    (
        "Не удалось открыть Windows Filtering Platform (нужны права администратора)",
        "Could not open Windows Filtering Platform (administrator required)",
    ),
    (
        "Не удалось создать WFP sublayer",
        "Could not create WFP sublayer",
    ),
    (
        "Не удалось добавить правило WFP для loopback",
        "Could not add WFP loopback rule",
    ),
    (
        "Не удалось получить AppId для WFP",
        "Could not get application ID for WFP",
    ),
    (
        "Не удалось добавить правило WFP для ядра",
        "Could not add WFP engine rule",
    ),
    (
        "Не удалось добавить блокирующее правило WFP",
        "Could not add WFP blocking rule",
    ),
    (
        "Нет активного подключения с поддержкой переключения на лету",
        "No active connection supports live switching",
    ),
    ("Kill-Switch отключён.", "Kill switch disabled."),
    (
        "Подключение уже запущено или запускается.",
        "Connection already active or starting.",
    ),
    (
        "Остановка службы подключения",
        "Stopping connection service",
    ),
    ("Ошибка остановки подключения", "Could not stop connection"),
    ("Запуск отменён.", "Startup canceled."),
    (
        "Системный прокси Windows включён: 127.0.0.1:{}",
        "Windows proxy enabled: 127.0.0.1:{}",
    ),
    (
        "Не удалось включить системный прокси: {}",
        "Could not enable system proxy: {}",
    ),
    (
        "Kill-Switch активирован: исходящий трафик заблокирован до переподключения или отключения.",
        "Kill switch active. Outbound traffic blocked until reconnect or disconnect.",
    ),
    (
        "Не удалось активировать Kill-Switch: {}",
        "Could not activate kill switch: {}",
    ),
    (
        "Ядро тестового подключения завершилось. {}",
        "Test engine exited. {}",
    ),
    (
        "Отсутствует входящее подключение для теста",
        "No inbound for testing",
    ),
    (
        "Для теста нужны локальные прокси без изменения настроек системы.",
        "Tests require local proxies without changing system settings.",
    ),
    ("Порт тестового подключения не задан", "Test port not set"),
    (
        "Для теста нужен отдельный локальный прокси.",
        "A separate local proxy is required for testing.",
    ),
    (
        "Локальный мост для теста должен требовать пароль.",
        "Test bridge must require a password.",
    ),
    (
        "Для теста нужен отдельный локальный прокси",
        "A separate local proxy is required for testing",
    ),
    (
        "Не удалось измерить задержку через профиль",
        "Could not measure profile latency",
    ),
    (
        "Сервис измерения отклонил запрос.",
        "Test service rejected request.",
    ),
    (
        "Не удалось начать загрузку через профиль",
        "Could not start download via profile",
    ),
    (
        "Сервис измерения отклонил загрузку.",
        "Test service rejected download.",
    ),
    ("Загрузка через профиль прервалась", "Download interrupted"),
    (
        "Через профиль не удалось загрузить данные.",
        "Could not download data via this profile.",
    ),
    (
        "Некорректный путь для компиляции .srs",
        "Invalid .srs compilation path",
    ),
    (
        "Истекло время компиляции списка в .srs",
        "Rule set compilation timed out",
    ),
    (
        "sing-box не смог скомпилировать список в .srs: {}",
        "sing-box could not compile rule set: {}",
    ),
    (
        "Эта сборка ядер поддерживает Windows x64.",
        "These engines require Windows x64.",
    ),
    ("Некорректный путь к ядру", "Invalid engine path"),
    ("Не удалось загрузить {}", "Could not download {}"),
    ("Не удалось установить {}", "Could not install {}"),
    (
        "Размер архива не совпадает с релизом.",
        "Archive size does not match the release.",
    ),
    (
        "Загружен слишком большой архив.",
        "Downloaded archive is too large.",
    ),
    (
        "Контрольная сумма SHA-256 архива не совпадает с релизом.",
        "Archive SHA-256 does not match the release.",
    ),
    ("Недопустимый путь в архиве", "Invalid archive path"),
    (
        "В архиве отсутствует исполняемый файл.",
        "Archive contains no executable.",
    ),
    (
        "Локальный порт {} недоступен",
        "Local port {} is unavailable",
    ),
    (
        "Xray завершился во время запуска sing-box ({}).",
        "Xray exited during sing-box startup ({}).",
    ),
    (
        "Xray завершился во время запуска sing-box ({}): {}",
        "Xray exited during sing-box startup ({}): {}",
    ),
    ("sing-box завершился ({}).", "sing-box exited ({})."),
    ("Xray завершился ({}).", "Xray exited ({})."),
    ("Порт подключения не задан.", "Connection port not set."),
    ("Мосты Xray не заданы", "Xray bridges not configured"),
    ("Мосты Xray не заданы.", "Xray bridges not configured."),
    (
        "Мост Xray должен использовать локальный адрес IPv4.",
        "Xray bridge must use a local IPv4 address.",
    ),
    ("Порт моста Xray не задан", "Xray bridge port missing"),
    (
        "Истекло время проверки конфигурации {}",
        "Configuration check timed out for {}",
    ),
    (
        "{} отклонил конфигурацию ({}): {}",
        "{} rejected the configuration ({}): {}",
    ),
    (
        "{} отклонил конфигурацию ({}). Проверьте журнал.",
        "{} rejected the configuration ({}). Check the log.",
    ),
    ("Не удалось запустить {}", "Could not start {}"),
    (
        "Не удалось зарегистрировать процесс {}",
        "Could not register process {}",
    ),
    (
        "Поток настроек ядра закрыт",
        "Engine configuration stream closed",
    ),
    (
        "Истекло время передачи настроек {}",
        "Timed out sending configuration to {}",
    ),
    (
        "Не удалось передать настройки {}",
        "Could not send configuration to {}",
    ),
    (
        "{} завершился во время запуска ({}): {}",
        "{} exited during startup ({}): {}",
    ),
    (
        "{} завершился во время запуска ({}). Проверьте журнал.",
        "{} exited during startup ({}). Check the log.",
    ),
    ("{} не подтвердил запуск", "{} did not confirm startup"),
    (
        "{} завершился во время запуска ({}).",
        "{} exited during startup ({}).",
    ),
    ("{} не остановился вовремя.", "{} did not stop in time."),
    (
        "Не удалось открыть настройки системного прокси Windows",
        "Could not open Windows proxy settings",
    ),
    (
        "Не удалось записать параметр системного прокси",
        "Could not write system proxy setting",
    ),
    (
        "Не удалось записать адрес системного прокси",
        "Could not write system proxy address",
    ),
    ("Ядро уже завершилось", "Engine already exited"),
    (
        "Пароль резервной копии должен содержать не менее 6 символов",
        "Backup password must contain at least 6 characters",
    ),
    (
        "Не удалось подготовить резервную копию",
        "Could not prepare backup",
    ),
    ("Ошибка генерации соли: {}", "Salt generation failed: {}"),
    ("Ошибка генерации nonce: {}", "Nonce generation failed: {}"),
    (
        "Не удалось зашифровать резервную копию",
        "Could not encrypt backup",
    ),
    (
        "Файл не является резервной копией BREWER-E",
        "Not a BREWER-E backup file",
    ),
    (
        "Неверный пароль или повреждённая резервная копия",
        "Wrong password or damaged backup",
    ),
    (
        "Некорректный формат данных внутри резервной копии",
        "Invalid backup contents",
    ),
    (
        "Некорректные параметры Argon2id: {}",
        "Invalid Argon2id parameters: {}",
    ),
    ("Ошибка деривации ключа: {}", "Key derivation failed: {}"),
    ("Не удалось прочитать настройки", "Could not read settings"),
    ("Не удалось открыть настройки", "Could not open settings"),
    (
        "Не удалось прочитать формат настроек",
        "Invalid settings format",
    ),
    ("Нет каталога настроек", "No settings directory"),
    (
        "Не удалось подготовить настройки",
        "Could not prepare settings",
    ),
    (
        "Не удалось защитить настройки",
        "Could not protect settings",
    ),
    (
        "Не удалось создать каталог настроек",
        "Could not create settings directory",
    ),
    (
        "Нет доступа к каталогу настроек",
        "Cannot access settings directory",
    ),
    ("Не удалось записать настройки", "Could not write settings"),
    (
        "Не удалось сохранить настройки на диск",
        "Could not save settings to disk",
    ),
    (
        "Не удалось заменить файл настроек",
        "Could not replace settings file",
    ),
    (
        "Ожидается значение для --owner-sid",
        "Expected a value for --owner-sid",
    ),
    (
        "Ожидается путь для --data-dir",
        "Expected a path for --data-dir",
    ),
    ("Неизвестный аргумент: {}", "Unknown argument: {}"),
    (
        "Установка службы доступна только в Windows",
        "Service installation requires Windows",
    ),
    (
        "Удаление службы доступно только в Windows",
        "Service removal requires Windows",
    ),
    (
        "Режим службы доступен только в Windows",
        "Service mode requires Windows",
    ),
    (
        "Не удалось создать Tokio runtime для службы",
        "Could not create service runtime",
    ),
    (
        "Ошибка подключения клиента к Named Pipe",
        "Named pipe connection failed",
    ),
    (
        "Не удалось создать Security Descriptor для Named Pipe",
        "Could not create a named pipe security descriptor",
    ),
    (
        "Не удалось создать Named Pipe службы BREWER-E",
        "Could not create the BREWER-E service pipe",
    ),
    (
        "Named Pipe сервер поддерживается только в Windows",
        "Named pipe server requires Windows",
    ),
    (
        "Не удалось определить путь к brewer-daemon.exe",
        "Could not locate brewer-daemon.exe",
    ),
    (
        "Не удалось открыть Service Control Manager (нужны права администратора)",
        "Could not open Service Control Manager (administrator required)",
    ),
    (
        "Не удалось обновить службу BREWER-E",
        "Could not update BREWER-E service",
    ),
    (
        "Не удалось зарегистрировать службу BREWER-E",
        "Could not register BREWER-E service",
    ),
    (
        "Не удалось запустить службу BREWER-E",
        "Could not start BREWER-E service",
    ),
    (
        "Не удалось удалить службу BREWER-E",
        "Could not remove BREWER-E service",
    ),
    (
        "Не удалось определить каталог локальных данных",
        "Could not locate local application data",
    ),
    (
        "Запуск с правами администратора отменён.",
        "Administrator launch canceled.",
    ),
    (
        "Не удалось запустить BREWER-E от имени администратора: {}",
        "Could not start BREWER-E as administrator: {}",
    ),
    ("Доступно только в Windows", "Available only on Windows"),
    (
        "Не удалось прочитать PNG-логотип",
        "Could not read PNG logo",
    ),
    ("Не удалось декодировать логотип", "Could not decode logo"),
    (
        "Неподдерживаемый формат PNG-логотипа",
        "Unsupported PNG format",
    ),
    ("Открыть BREWER-E", "Open BREWER-E"),
    ("Подключиться", "Connect"),
    ("Отключиться", "Disconnect"),
    ("Выйти", "Quit"),
    ("Не удалось собрать меню трея", "Could not create tray menu"),
    (
        "Не удалось создать иконку трея",
        "Could not create tray icon",
    ),
    (
        "Не удалось установить иконку трея",
        "Could not install tray icon",
    ),
    ("Выбран самый быстрый сервер.", "Fastest server selected."),
    (
        "Сначала запустите «Проверить все» для замера скорости.",
        "Run Test all first to measure speed.",
    ),
    (
        "Служба Windows установлена, автозапуск в трее (выключенный режим) настроен.",
        "Windows service installed. Start minimized in the tray is configured.",
    ),
    (
        "Служба Windows BREWER-E установлена и запущена.",
        "BREWER-E service installed and started.",
    ),
    (
        "Служба Windows BREWER-E удалена.",
        "BREWER-E service removed.",
    ),
    ("Добавлено профилей: {}", "Profiles added: {}"),
    ("Новых профилей не найдено.", "No new profiles found."),
    ("Некорректная широта", "Invalid latitude"),
    ("Некорректная долгота", "Invalid longitude"),
    (
        "Подписка обновлена (новых: {}).",
        "Subscription updated. New profiles: {}.",
    ),
    (
        "Список загружен и подготовлен.",
        "List downloaded and ready.",
    ),
    ("Обновлено списков: {}.", "Lists updated: {}."),
    ("Список «{}» загружен.", "List “{}” downloaded."),
    (
        "Укажите корректный порт (1–65535)",
        "Enter a valid port (1–65535)",
    ),
    (
        "Настройки сохранены и применены.",
        "Settings saved and applied.",
    ),
    ("Резервная копия сохранена: {}", "Backup saved to {}"),
    ("Ошибка записи файла: {}", "File write error: {}"),
    ("Ошибка чтения файла: {}", "File read error: {}"),
    ("Резервная копия успешно восстановлена.", "Backup restored."),
    ("{} мс · {} Мбит/с", "{} ms · {} Mbps"),
    ("Ошибка теста: {}", "Test failed: {}"),
    ("{} активных", "{} active"),
    ("{} узлов", "{} nodes"),
    ("Проверка серверов: {} из {}", "Testing servers: {} of {}"),
    ("Проверка остановлена · {} из {}", "Test stopped · {} of {}"),
    ("Проверка завершена · {} из {}", "Test complete · {} of {}"),
    ("{} мс", "{} ms"),
    ("{} Мбит/с", "{} Mbps"),
    ("Профилей: {}", "Profiles: {}"),
    ("Белый", "Bypass"),
    ("Чёрный", "VPN"),
    ("Универс.", "Any"),
    ("домены + IP", "Domains + IP"),
    ("домены", "Domains"),
    ("{} прилож.", "{} apps"),
    ("Блокировать", "Block"),
    ("Профиль не выбран", "No profile selected"),
    ("{}/с", "{}/s"),
    ("{} ГБ", "{} GB"),
    ("{} МБ", "{} MB"),
    ("{} КБ", "{} KB"),
    ("{} Б", "{} B"),
    ("{} — группа уже существует", "{} — group already exists"),
    ("Неизвестный шаблон", "Unknown preset"),
    ("Резервная копия BREWER-E", "BREWER-E backup"),
];
