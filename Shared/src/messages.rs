//! Map only engine diagnostics at presentation boundaries. Saved projects,
//! transcripts, track names and error comparisons retain the original values.

pub fn english_message(message: &str) -> Option<&'static str> {
    Some(match message {
        "Аудиодорожка пуста" => "The audio track is empty",
        "Аудиофайл изменился. Открой его заново." => {
            "This audio file has changed. Reopen it to continue."
        }
        "В выбранной дорожке нет звука." => {
            "The selected track has no audio."
        }
        "В субтитрах нет реплик." => "No cues in the subtitle file.",
        "В файле нет аудиодорожки" => "No audio track in this file",
        "В файле нет поддерживаемых аудиодорожек." => {
            "This file has no supported audio tracks."
        }
        "В этом файле не удалось перейти к фрагменту. Попробуй с начала." => {
            "Unable to seek in this file. Try playing it from the beginning."
        }
        "Введи текст для перевода" => "Enter text to translate",
        "Версия проекта не поддерживается. Проверь обновления DickTator." => {
            "This project version is unsupported. Check for DickTator updates."
        }
        "Все поля перевода уже заполнены." => {
            "All the translations are already filled in."
        }
        "Выбери аудиофайл" => "Choose an audio file",
        "Выбери источник звука" => "Choose an audio source",
        "Выбери папку" => "Choose a folder",
        "Выбери папку для записи" => "Choose a recording folder",
        "Выбери папку для исправленной копии." => {
            "Choose where to save the edited copy."
        }
        "Выбери папку для результата" => "Choose an output folder",
        "Выбери русский или английский язык" => {
            "Choose Russian or English"
        }
        "Выбери язык речи" => "Choose the spoken language",
        "Выбор дорожки доступен только для медиафайла." => {
            "Track selection is only available for media files."
        }
        "Выбранная дорожка недоступна. Открой файл заново." => {
            "The selected track is unavailable. Reopen the file."
        }
        "Дождись готовой расшифровки." => {
            "Wait for transcription to finish."
        }
        "Дорожки записаны. Обработай их в «Файлах» для полной расшифровки." => {
            "The tracks were saved. Open them in Files to finish transcription."
        }
        "Не найдены модели перевода. Распакуй приложение целиком." => {
            "Missing translation models. Extract the entire download."
        }
        "Не удалось завершить перевод." => {
            "Translation could not be completed."
        }
        "Не удалось записать звук вовремя" => {
            "Audio could not be written in time"
        }
        "Не удалось запустить обработку" => "Unable to start processing",
        "Не удалось запустить перевод." => "Unable to start translation.",
        "Не удалось начать распознавание" => {
            "Unable to start speech recognition"
        }
        "Не удалось открыть запись. Проверь, что файлы на месте." => {
            "Unable to open the recording. Check that all the files are in place."
        }
        "Не удалось открыть модели распознавания" => {
            "Unable to load the speech recognition models"
        }
        "Не удалось открыть проект. Проверь формат файла DickTator." => {
            "Unable to open the project. Check the DickTator file format."
        }
        "Не удалось открыть субтитры." => "Unable to open subtitles.",
        "Не удалось открыть файл" => "Unable to open the file",
        "Не удалось прочитать всю аудиодорожку" => {
            "Unable to read the entire audio track"
        }
        "Не удалось прочитать параметры" => "Unable to read settings",
        "Не удалось прочитать правки" => "Unable to read edits",
        "Не удалось прочитать субтитры." => "Unable to read subtitles.",
        "Не удалось сохранить проект." => "Unable to save the project.",
        "Не удалось сохранить промежуточный проект." => {
            "Unable to save the recovery project."
        }
        "Не удалось сохранить результат. Проверь доступ к папке и место на диске." => {
            "Unable to save the result. Check folder permissions and free space."
        }
        "Неподдерживаемый формат звука" => "Unsupported audio format",
        "Нет готового текста" => "No text available yet",
        "Нет задачи." => "No active job.",
        "Нет записи." => "No recording.",
        "Нет изменений для сохранения." => "There are no changes to save.",
        "Нет результата" => "No result",
        "Обработка отменена" => "Processing cancelled",
        "Открыт текст. Проверь, что все дорожки WAV целы и лежат рядом с проектом." => {
            "Opened the transcript only. Check all WAV tracks and keep them next to the project."
        }
        "Папка записи недоступна. Верни её на место и повтори сохранение." => {
            "The recording folder is unavailable. Restore it to its original location and save again."
        }
        "Проверь длину и символы в исправленной фразе." => {
            "Check the length and characters in the edited cue."
        }
        "Проверь модели перевода." => "Check the translation models.",
        "Проверь название источника" => "Check the source name",
        "Проверь папку" => "Check the folder",
        "Проверь папку." => "Check the folder.",
        "Проверь параметры записи" => "Check recording settings",
        "Проверь правки. У каждой фразы должен быть оригинал." => {
            "Check your edits. Each cue needs its original text."
        }
        "Язык фразы можно изменить только на дорожке с автоопределением." => {
            "The cue language can only be changed on a track with automatic language detection."
        }
        "Проверь таймкоды и разделение реплик в SRT или WebVTT." => {
            "Check the timestamps and cue breaks in the SRT or WebVTT file."
        }
        "Проверь уровни записи." => "Check recording levels.",
        "Проверь целостность файлов перевода" => {
            "Check the translation model files"
        }
        "Проверь язык дорожки." => "Check the track language.",
        "Проект слишком большой. Текст и субтитры сохранены отдельно." => {
            "The project is too large. Text and subtitles were saved separately."
        }
        "Раздели субтитры на части до 8 МБ и 50 000 реплик." => {
            "Split the subtitles into files of up to 8 MB and 50,000 cues each."
        }
        "Распознавание не успевает за звуком" => {
            "Transcription is falling behind the audio"
        }
        "Сбой записи звука" => "Audio recording failed",
        "Сохрани субтитры в UTF-8 и повтори попытку." => {
            "Save the subtitles as UTF-8 and try again."
        }
        "Уже сохраняю правки." => "Already saving edits.",
        "Формат источника изменился. Запусти запись заново." => {
            "The source format changed. Restart recording."
        }
        "Экспорт WAV отменён." => "WAV export cancelled.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::english_message;
    #[test]
    fn matches_only_complete_engine_diagnostics() {
        assert_eq!(
            english_message("Обработка отменена"),
            Some("Processing cancelled")
        );
        for other in [
            "",
            "denied",
            "Сказано: Обработка отменена",
            "Hello",
            "Тестовый источник закрыт.",
        ] {
            assert_eq!(english_message(other), None);
        }
    }
}
