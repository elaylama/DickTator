DickTator для Windows x64 · 0.5.0-preview.2

Распакуй весь ZIP в одну папку и открой DickTator.exe. Оставь рядом папки
Translations и Licenses. Интернет, установщик и права администратора не нужны.
Это предварительная сборка без подписи Authenticode.

При запуске откроется диктовка. Удерживай выбранную клавишу, пока говоришь.
Для записи, субтитров, файлов и перевода нажми «Открыть студию».
Кнопка «Компактный вид» возвращает к диктовке.

Меню открываются на русском или английском по настройкам Windows.
«Речь · Авто» распознаёт оба языка, даже если собеседники меняются.
Говорите по очереди. Два голоса на одном микрофоне могут смешаться.
На коротких репликах и без паузы проверь первые слова после смены языка.
Нажми RU или EN, чтобы зафиксировать язык речи. Язык меню не изменится.

Запись и субтитры
1. Выбери микрофон или отключи его. Чтобы записать приложение, запусти в нём
   звук, нажми «Обновить» и выбери нужный процесс. Можно добавить ещё один.
   «Поменять местами» меняет порядок приложений вместе с их настройками.
   Кнопка питания возвращает выбранный микрофон, пока открыт этот сеанс.
   Для изоляции процесса и его дочерних процессов нужна сборка Windows 20348
   или новее. Если в списке есть и браузер, и его дочерний проигрыватель,
   выбери один из них. Studio проверит пересечение источников до записи.
   Чтобы записать всё устройство вывода по умолчанию, выбери
   «Весь звук Windows» вместо отдельных приложений.
2. Оставь «Авто» или выбери RU либо EN для каждого источника отдельно.
   Включи перевод, чтобы получить русские и английские реплики на обоих
   языках. До старта проверь разрешения и согласие участников.
3. Во вкладке «Запись» выбери папку. По умолчанию это DickTator в «Музыке».
   Нажми «Записать» и дождись «Идёт запись». Пока видно «Подключаю…»,
   можно прервать запуск на этой вкладке кнопкой «Отмена» или клавишей Esc.
   Если источник ещё занят после отмены, подожди, пока драйвер его
   освободит. Проверь устройство и нажми «Записать» ещё раз.
   Для каждой дорожки доступны уровень 25–200% и кнопка
   «Заглушить». Уровень и заглушение можно задать ещё до старта.
   Они меняют только запись и распознавание. При 200% амплитуда удваивается,
   громкие пики могут исказиться. Для распознавания очень тихого голоса
   движок может сам усилить звук. Это не меняет показания индикатора
   или громкость в WAV. После остановки проверь, на каких дорожках
   не было звука, а на каких не удалось распознать речь. Заглушённый
   источник остаётся подключённым, на дорожке будет тишина. Общая пауза
   вырезает отрезок из всех дорожек. После «Стоп» дождись завершения.
4. В отдельной папке сеанса появятся WAV для каждого источника, tracks.txt
   со списком дорожек и, если распознана речь, TXT, SRT и VTT. Дорожки длиннее
   часа разбиваются на части. При переводе двуязычного разговора ru.* и
   en.* содержат все реплики на одном языке даже для одной дорожки, если
   все реплики переведены. Проект с «Авто» можно открыть в версии
   0.5 Preview 2 или новее. Проверь свободное место.
   Час с монофоническим микрофоном и двумя стереоприложениями при 48 кГц
   занимает около 1,73 ГБ. Со стереомикрофоном потребуется около 2,07 ГБ.
   Для стереовхода оба канала сохраняются в одном WAV. Распознавание
   учитывает речь слева и справа. Для переноса копируй папку целиком.
5. Вкладка «Субтитры» не сохраняет звук. Нажми «Поверх окон» для плавающих
   титров. Если источников несколько, у каждого своя колонка с названием,
   фразой и её переводом. Заглушённые дорожки скрыты. Сохрани нужный
   текст перед блокировкой, сном, новой сессией или выходом.

Прослушивание и правка
• Открой session.dicktator на вкладке «Файлы» или перетащи проект в окно.
  В Проводнике можно выбрать «Открыть с помощью» и указать DickTator.exe.
  Приложение развернётся из трея. Перед сменой файла заверши обработку
  или правку в разделе «Файлы».
  Оставь WAV рядом для прослушивания. После аварийного закрытия ищи в папке
  записи последний полный recovery-….dicktator. Последние секунды и фразы
  могут отсутствовать. Дорожки WAV можно распознать и по отдельности.
  Если закончилось место, скопируй всю папку на диск со свободным местом.
  Открой копию и проверь каждую дорожку до удаления исходных файлов.
  Звук может быть длиннее расшифровки. При прослушивании и экспорте
  короткая дорожка дополняется тишиной до конца восстановленной записи.
  Если последняя часть WAV утеряна, более поздние реплики из аварийной
  копии можно прочитать, исправить и экспортировать без звука.
• Нажми Ctrl+F и найди слово в оригинале или переводе. Нажми на время
  реплики, чтобы прослушать её. Время активных реплик подсвечивается цветом
  дорожки. Перематывай по звуковой волне, кнопками −5 с и +5 с или стрелками.
  Нажми на имя дорожки для прослушивания только её, ещё раз для возврата
  к общему миксу. Кнопка «В WAV» сохранит весь выбранный звук в новой
  папке, стерео 48 кГц.
  Для перехода между страницами по 200 реплик выбери диапазон над текстом
  или нажми Ctrl+Page Up / Page Down. Поиск, кнопки копирования и экспорт
  охватывают весь текст.
• «К фразе» или Ctrl+J в развёрнутой расшифровке покажет ближайшую реплику
  с учётом поиска и дорожки. Позиция звука сохранится. Нажми Ctrl+E,
  чтобы отредактировать найденную фразу.
• «Правка» открывает редактор. Ctrl+[ и Ctrl+] переключают реплики.
  Если «Авто» ошиблось, выбери RU или EN у оригинала. Изменится язык
  только этой фразы. Введённый перевод сохранится.
  «Перевести пустые поля» сохраняет введённые переводы. Чтобы перевести
  фразу заново, очисти её перевод. Ctrl+S сохраняет копию без изменения
  исходных файлов и времени реплик. Новый проект рядом с записью использует
  те же WAV. В одноимённой папке находится текстовая копия с субтитрами.

Файлы и перевод
• Если в «Авто» появилось «Часть фраз без перевода», распознавание
  продолжится. Сохрани результат и выйди из приложения. Распакуй весь
  ZIP заново и открой проект через «Файлы». Нажми «Правка», затем
  «Перевести пустые поля» и «Сохранить копию».
• Перетащи аудио или видео в окно или выбери его через «Файлы». В файле
  с несколькими дорожками укажи нужную. Проверь язык речи и нажми
  «Распознать». Поддерживаются WAV, MP3, FLAC и Opus. В M4A, MP4, MKV,
  WebM, OGG, AIFF и CAF результат зависит от кодека.
• Для субтитров задай исходный язык вручную. В «Файлах» можно открыть
  или перевести готовые субтитры SRT и WebVTT
  в UTF-8 и SRT в UTF-16 с BOM. До 8 МиБ и 50 000 реплик. Точность до
  миллисекунды. Оформление и расположение строк в копию не переносятся.
  При переводе частей одного предложения учитывается продолжение в соседних
  репликах той же дорожки. Время строк и ручные переводы сохраняются.
• Во вкладке «Перевод» введи текст и нажми «Перевести». «Авто» выбирает
  направление по кириллице и латинице. Проверь короткие и смешанные тексты.
  Кнопка направления до перевода отключает «Авто» и меняет язык вручную,
  после перевода переносит результат в поле ввода.
• Можно скопировать текст или сохранить результат на диск. Буфер обмена может
  синхронизироваться средствами Windows. Проверяй важные имена и числа.

Диктовка
• Останови запись и живые субтитры. Выбери микрофон и язык речи.
  По умолчанию используется F8. Можно выбрать F9 или F10.
  Поставь курсор в поле и удерживай выбранную клавишу. Дождись «Слушаю»,
  произнеси фразу и отпусти. Esc отменяет фразу. Если при загрузке модели
  видишь просьбу нажать ещё раз, дождись готовности и снова зажми клавишу.
• Перед каждой новой фразой дождись «Слушаю». Если видишь
  «Скопируй и повтори», скопируй предыдущую фразу и снова зажми клавишу.
• Если фокус или доступность поля нельзя подтвердить, скопируй текст вручную
  в течение 30 секунд. В меню значка в трее в это время есть команда
  «Скопировать диктовку». Если видишь «Проверь вставку», сначала проверь поле.
  Можно отключить автовставку. Диктовка не сохраняет аудиофайлы.
• «Доступ к микрофону» открывает системные разрешения. Если клавиша занята,
  выбери другую. Перед переносом программы отключи запуск при входе.

Управление
Ctrl+1…5 меняет вкладки. Ctrl+Enter запускает или останавливает обработку.
Закрой или сверни окно, чтобы убрать его в трей. Нажми значок для возврата.
Правой кнопкой можно поставить запись на паузу или остановить её.
При блокировке и сне захват останавливается.
Правки реплик остаются в памяти. После входа вернись в тот же раздел.
На шкале можно перемотать звук и нажать имя дорожки для её прослушивания.
Выбери «Завершить DickTator» и дождись закрытия файлов перед извлечением диска.

DickTator for Windows x64 · 0.5.0-preview.2

Extract the entire ZIP and keep Translations and Licenses beside DickTator.exe.
This unsigned preview runs locally without an installer or administrator rights.

The interface follows your Windows language preferences (English or Russian).
Dictation opens first. Hold the selected key while speaking. Speech set to Auto
allows Russian and English in the same session. Give each person time to finish.
Overlapping voices, abrupt switches and very short replies may cause errors.
Choose RU or EN to lock the speech language without changing the menus.
Choose Open Studio for recording, captions, files and translation.
Choose Compact view to return to dictation.

• Recording. Select the microphone or switch it off. Play sound in an
  application, refresh and select its process. Each input can follow
  language changes independently or use a fixed language. Enable Translate
  for translation in both directions. On build 20348 or later, record up to
  two independent application process trees. If a browser and its audio
  helper both appear in the list, choose one of them. Studio checks for
  overlap before recording. Swap apps changes their order and keeps
  their settings. Turning the mic back on restores the selected device.
  Choose All Windows audio instead of individual apps to capture the
  entire default playback device. Check consent and disk space before
  starting. The default location is Music\DickTator.
• Click Record and wait for the status to change to “Recording”. While
  connecting, click Cancel or press Esc on that tab. Pause removes
  the interval. Stop finishes the recording. If a source is still busy after
  cancellation, let the driver release it, then click Record again.
  Set gain (25–200%) and mute per source before or during capture. Both affect
  only recording and recognition. At 200% the amplitude doubles and loud
  peaks can clip. Automatic boost for very quiet speech applies only to
  recognition. Meters and WAV audio keep their original levels.
  After stopping, check for tracks with no audio or with
  sound but no recognized speech.
  Muted tracks stay connected and keep their timing with silence.
  Each session has a new folder with separate hourly WAV tracks, tracks.txt,
  and TXT, SRT and WebVTT files if speech was detected. For translated
  two-language sessions, ru.* and en.* also present the full conversation
  in each language, even with one bilingual track. Projects using Auto
  require 0.5 Preview 2 or later. At 48 kHz, one hour with a mono microphone and two stereo
  apps needs about 1.73 GB, or 2.07 GB with a stereo microphone.
  Stereo microphone channels share one WAV. Speech on either side is used
  for recognition. Copy the entire session folder to move a project.
• Captions. Live captions do not save audio. Always on top shows a
  floating caption panel. With multiple sources, each has its own column
  with the source name, original speech and translation. Muted tracks stay
  hidden. Save captions before locking your PC, putting it to sleep,
  starting over or quitting.
• Files. Drop or select a media file, choose an audio stream if
  several are available, set its language and press Transcribe.
  WAV, MP3, FLAC and Opus are supported. M4A, MP4, MKV, WebM, Ogg, AIFF and
  CAF support depends on the codec. Select the subtitle language manually.
  Open UTF-8 SRT or WebVTT files, or
  UTF-16 SRT files with a BOM. The limits are 8 MiB and 50,000 cues.
  Copies preserve millisecond timing and discard styles and layout.
  Translation can use the rest of a sentence across consecutive cues on
  the same track. Timestamps and manual translations stay intact.
• Reopen session.dicktator under Files. Keep the WAV parts beside it for
  playback. After an interruption look for the last complete recovery file
  (recovery-….dicktator). The final seconds and phrases may be missing.
  If the drive filled up, copy the entire folder to a drive with free
  space. Check all tracks there before deleting any originals. Recovered
  audio may extend beyond the transcript. During playback and export
  shorter tracks are padded with silence to match the longest one.
  If the final WAV part is missing, later phrases in the recovery file
  can still be read, edited and exported without audio.
  Explorer's Open with command restores the running copy from the tray.
  Finish any work or edits in Files before opening another project.
• Ctrl+F searches both languages. Click a timecode to listen. Active
  timecodes use their track colors. Drag along the waveform, press the arrow
  keys or skip five seconds with −5 s and +5 s. Click a track name to listen
  to it alone or click it again for the full mix. To WAV exports the selected
  track or mix to 48 kHz stereo.
  Pick a range or use Ctrl+Page Up / Page Down for pages of 200 cues.
  Search, copy buttons and export include every page.
• In the expanded transcript, click Locate or press Ctrl+J to show the
  closest cue for the current search and track without moving playback.
  Press Ctrl+E to edit it.
• Edit opens the editor. Ctrl+[ and Ctrl+] move between phrases.
  If Auto chose the wrong language, select RU or EN beside the original
  text. Only this phrase changes. Its existing translation is preserved.
  Choose Fill missing translations to translate empty fields. Clear a
  translation to generate it again. Ctrl+S saves a copy with the same timing.
  A new project next to the recording reuses its WAV files. The folder with
  the same stem holds a text-only copy and subtitles.
• If Auto reports that some phrases lack a translation, transcription
  continues. Save the result before quitting. Extract the entire ZIP again,
  reopen the project in Files and choose Edit, Fill missing translations,
  then Save a copy.
• Translation. Enter text and click Translate. Auto selects a direction
  from Cyrillic or Latin letters. Check short or mixed text. Swapping before
  translation overrides Auto. Swapping after translation uses the result as
  the next input. Copy or save the output.
  Clipboard history or sync can retain copied text. Check important details.
• Dictation. Stop recording and live captions first. The default key is
  F8. You can also choose F9 or F10. Click a text field and hold your key.
  Wait for Listening before each phrase. Speak and release to insert.
  Esc cancels the phrase. If prompted, hold the key again once the model
  loads. If you see “Copy and press again”, copy the previous phrase before
  starting the next one. Turn off automatic insertion for manual copying.
  If the target is uncertain, copy the result within 30 seconds.
  During that time, Copy dictation is also available in the tray menu.
  Check the editor first to avoid inserting twice.
• Ctrl+1 through Ctrl+5 switch tabs. Ctrl+Enter starts or stops processing.
  Close or minimize to hide the window in the tray. Click its icon to restore.
  Right-click to pause, stop or quit. Lock and sleep stop capture. Unsaved cue edits
  stay in memory. Reopen the same tab after unlocking to continue.
  Drag on the waveform to seek. Click a track name to hear it alone.
  Wait for pending writes before removing the drive. Disable launch at
  login before moving the app.
