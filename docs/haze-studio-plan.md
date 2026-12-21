# Haze jako wirtualne studio gitarowe

## Cel

Gitarzysta otwiera Haze bez KATANY, uruchamia suchy riff albo podłącza gitarę, buduje brzmienie przeciągając sprzęt, porównuje dwa ustawienia przy podobnej głośności i nagrywa pomysł. Ten sam zestaw może później otworzyć w programie do nagrywania (DAW). Po podłączeniu KATANY nadal ma do dyspozycji dotychczasowy edytor.

[AmpliTube 5 według IK Multimedia](https://ikmultimedia.com/products/amplitube5) jest punktem odniesienia dla obsługi torów szeregowych i równoległych, pracy z kolumnami i mikrofonami, nagrywania oraz integracji z DAW. Haze zachowuje własny wygląd, obsługę Linuksa i integrację z KATANĄ. Miarą sukcesu będzie możliwość wykonania tych samych zadań muzycznych. Liczbę modeli warto zwiększać dopiero po testach odsłuchowych.

## Co już mamy

- W `crates/haze-dsp/src/chain.rs` działa tor z konkretnymi blokami, obsługą NAM, IR, DI i sekcją ćwiczeń. Wątek audio działa bez blokad i alokacji. Zachować tę zasadę przy każdej zmianie.
- `conv.rs`, `nam.rs`, `blocks.rs`, `fx.rs` i `fxunit.rs` dostarczają elementy do ponownego użycia. [Audyt DSP](dsp-audit.md) daje bazę do mierzenia zakłóceń i obciążenia.
- W `crates/katana-studio` są już widoki Play, Library, Practice i Stage. Warto rozbudować Play, wykorzystać bibliotekę, tuner, perkusję, looper i import TONE3000. Mikser ćwiczeń pozostaje osobny od miksera wzmacniaczy.

## Jak ma wyglądać Play w trybie PC

| Obszar | Działanie |
|---|---|
| Górny pasek | Wybór presetu, cofanie, A/B, wyrównanie głośności odsłuchu, mierniki wejścia i wyjścia, uruchomienie DI |
| Środek | Duży panel wybranego urządzenia z czytelnymi gałkami, wartościami i resetem do ustawień domyślnych |
| Prawa szuflada | Wyszukiwanie sprzętu, ulubione, filtry Stomp / Amp / Cab / Rack / NAM / IR, odsłuch przed zatwierdzeniem |
| Dół | Zawsze widoczny przebieg sygnału, przeciąganie urządzeń między blokami, bypass, duplikowanie, usuwanie i wskaźnik przesterowania |
| Po wybraniu kolumny | Widok głośnika, wybór mikrofonów i mikser. Na małym ekranie szuflada chowa się po wyborze urządzenia |

Kliknięcie pustego miejsca i wybór z listy muszą pozwalać na to samo co przeciąganie. Nazwy i skróty dopasować do istniejącego angielskiego interfejsu.

## Kolejność prac

Szacunki dotyczą jednej osoby pracującej w pełnym wymiarze, przy ponownym użyciu istniejącego DSP. To budżety do sprawdzenia po prototypie. Pozyskanie własnych pomiarów kolumn, testy sprzętowe i dystrybucja na trzech systemach mogą wydłużyć prace.

### 0. Pomiar i prototyp obsługi · 1–2 tygodnie

1. Nagrać lub wybrać stałe próbki DI obejmujące delikatne arpeggia, akordy, palm muting i długie pojedyncze nuty. Przygotować presety clean, crunch i high gain.
2. Zapisać wyniki starego toru dla 48 kHz i buforów 64, 128 i 256 próbek. Mierzyć czas obliczeń, przerwy w audio, szczyty sygnału i rzeczywiste opóźnienie wejście–wyjście przez pętlę sprzętową.
3. Zrobić klikalny prototyp Play. Sprawdzić, czy gitarzysta bez instrukcji potrafi wstawić efekt, zamienić wzmacniacz i wrócić do poprzedniego brzmienia.

**Koniec etapu** — zapisane nagrania i wyniki odniesienia, wybrany komputer i interfejs testowy, lista problemów z obsługą.

### 1. Pierwsze wydanie testowe z edytowalnym torem · 4–6 tygodni

- Wprowadzić wersjonowany dokument zestawu PC. Zapisać kolejność, stałe identyfikatory instancji, typy urządzeń, parametry, bypass i odwołania do plików. Przygotować format pod przyszłe rozgałęzienia.
- Zacząć od jednej ścieżki z drive, wzmacniaczem lub NAM, kolumną IR, EQ, delayem i pogłosem. Umożliwić dwie niezależne instancje tego samego efektu. Wydzielić przetwarzanie gitary od transportu, perkusji i loopera.
- Budować nowy tor i ładować pliki poza wątkiem audio. Podmieniać gotowy tor na granicy bufora, wygładzać przejścia, zwalniać stary tor poza callbackiem. Zmiana gałki nie powinna przebudowywać toru.
- Wpiąć szufladę sprzętu, edycję i historię zmian w Play. Zachować stary tor jako opcję do czasu potwierdzenia zgodności. Starsze presety otwierać bez nadpisywania oryginału.
- Oznaczyć zestawy jako PC lub zgodne z konkretną KATANĄ. Przy próbie przeniesienia zestawu pokazać nieobsługiwane bloki i połączenia. Zapisywać na sprzęcie wyłącznie po świadomym wyborze zgodnej wersji.

**Koniec etapu** — podczas odtwarzania DI można przenieść EQ sprzed wzmacniacza za kolumnę, dodać drugi delay, cofnąć zmianę, zapisać zestaw i odtworzyć go po restarcie. Brak pliku NAM lub IR daje możliwość wskazania pliku bez utraty ustawień.

### 2. Kolumny i mikrofony · 3–5 tygodni

- Najpierw dwa niezależne IR-y na kolumnę z regulacją poziomu, panoramy, polaryzacji i opóźnienia. Dodać odsłuch solo, sumę mono oraz filtry dolno- i górnoprzepustowe.
- Przygotować jedną własną lub licencjonowaną serię pomiarów tej samej kolumny dla różnych mikrofonów, odległości i pozycji od środka do krawędzi. Na początku wybierać najbliższy pomiar i płynnie przełączać IR-y.
- Dla pojedynczego importowanego WAV pokazywać rzeczywiście dostępne parametry. Ruch mikrofonu udostępniać dla zestawów z mapą pomiarów. Dodać regulowany udział pomieszczenia.

**Koniec etapu** — gitarzysta uzyskuje dwa różne brzmienia tej samej kolumny, miesza je, sprawdza w mono i odtwarza zapisane ustawienia. Jeśli brakuje pomiarów, wydać najpierw mikser IR i osobno zaplanować widok mikrofonów.

### 3. Dwa wzmacniacze i stereo · 3–5 tygodni

Przykładowy zestaw do testów odsłuchowych

```text
                       ┌─ Clean → Cab A → Chorus ─┐
Gitara → Gate → Split ─┤                          ├─ Mixer → Delay stereo → Reverb → Out
                       └─ Drive → Lead → Cab B ───┘
```

- Dodać jedno rozdzielenie i sumowanie, poziom, panoramę, mute, solo i miernik na każdej gałęzi. Obsłużyć też czysty sygnał równoległy do efektów.
- Kompensować opóźnienie obliczeniowe gałęzi przed sumowaniem. Zachować celowe opóźnienie mikrofonów i efektów. Odrzucać pętle w połączeniach.
- Zmierzyć obciążenie dla dwóch modeli NAM i czterech IR-ów. Jeśli przekracza budżet, wskazać kosztowne bloki i zaproponować lżejszy zestaw.

**Koniec etapu** — dwie identyczne gałęzie po wyrównaniu poziomu i odwróceniu polaryzacji jednej znoszą się w teście liniowym. Preset z przykładu zachowuje stereo po zapisie i odczycie.

### 4. Brzmienia fabryczne i beta · 2–4 tygodnie

- Wybrać sześć charakterów od czystego po nowoczesny high gain. Dla każdego sprawdzić reakcję na siłę uderzenia i ściszenie gitary. Poprawiać modele na podstawie odsłuchów tych samych DI przy wyrównanej głośności.
- Przygotować 20 gotowych presetów z opisem zastosowania, w tym proste zestawy na słabszy komputer. Dodać filtrowanie po stylu, poziomie przesterowania i wymaganych zasobach.
- Przetestować instalację na czystym systemie, przenoszenie zestawu i brakujące pliki. Dołączyć tylko zasoby z prawem do redystrybucji. Zachować informacje o autorze i licencji.

**Koniec etapu** — wszystkie fabryczne presety działają offline po instalacji. Pięciu testerów próbuje samodzielnie zbudować i zapisać zestaw. Cel to co najmniej cztery udane próby w mniej niż trzy minuty.

### 5. Wtyczka do DAW · 5–9 tygodni

- Już w etapie 1 utrzymać API toru niezależne od urządzenia audio i okna. Teraz dodać osobny pakiet wtyczki. Zacząć od VST3 i jednego hosta testowego, np. REAPER. Potem rozważyć CLAP i AU.
- Zapewnić odtwarzanie stanu projektu, stabilne przypisania automatyzacji przez makra, synchronizację tempa, raportowanie opóźnienia i eksport offline. Obsłużyć różne rozmiary bufora oraz 44,1, 48 i 96 kHz, w tym modele wymagające resamplingu.
- Sprawdzić pracę kilku instancji, zamykanie i otwieranie edytora oraz wczytywanie projektów po aktualizacji.

**Koniec etapu** — projekt z dwiema instancjami, automatyką i własnym IR po ponownym otwarciu daje zgodny render. Porównać go z aplikacją samodzielną przy tym samym wejściu i ustawieniach.

### 6. Nagrywanie w aplikacji · 3–6 tygodni

- Dodać jednoczesny zapis suchej gitary i przetworzonego stereo, podkład, dogrywki, prostą oś czasu, metronom i eksport WAV. Zapis na dysk wykonywać poza wątkiem audio.
- Zachować DI razem z ustawieniami toru. Umożliwić zmianę brzmienia nagranej partii bez ponownego grania. Istniejący looper pozostawić do szybkich ćwiczeń.

**Koniec etapu** — można nagrać riff, dograć solo, zmienić wzmacniacz samego riffu i wyeksportować miks oraz osobne ścieżki.

## Warunki wydania

- Dla podstawowego zestawu na komputerze odniesienia przy 48 kHz i 128 próbkach cel to 30 minut bez przerw w audio i 99. percentyl czasu callbacku poniżej połowy czasu bufora, czyli około 1,33 ms. Zmierzyć osobno przełączanie presetów i wymagające zestawy. To proponowane progi, a nie wyniki Haze.
- Uruchamiać testy z `crates/haze-dsp/tests/quality.rs` i powtarzać audyt po zmianach DSP. Sprawdzać trzaski, aliasing, zanikanie pogłosu, pracę w ciszy i skoki poziomu.
- Sprawdzić otwieranie starych presetów, A/B, cofanie, Stage, looper oraz edycję MkII i Gen 3. Rozróżniać testy automatyczne i potwierdzenie na fizycznym wzmacniaczu.
- Przed wydaniem sprawdzić Linux, Windows i macOS. W wynikach podać system, interfejs, sterownik, bufor i wersję aplikacji.

## Pierwsze trzy zadania do repozytorium

1. **Test odniesienia** — jedno DI, trzy stare presety, powtarzalny render i raport porównawczy. Bez zmian interfejsu.
2. **Dokument zestawu PC** — test zapisu i odczytu dwóch niezależnych delayów, brakującego IR i starego presetu. Bez zapisu do KATANY.
3. **Działający przekrój aplikacji** — w Play przesunąć EQ przed lub za wzmacniacz podczas odtwarzania DI. Usłyszeć zmianę, cofnąć ją i przywrócić po restarcie. Dopiero potem przenosić pozostałe bloki.

Po trzecim zadaniu zaktualizować wycenę. Odłożyć rozbudowane modele 3D, sklep, społecznościową chmurę, trzeci równoległy tor i pełną edycję wielośladową do czasu sprawdzenia podstawowego sposobu pracy.

## Stan wdrożenia · 21 grudnia 2026

- [x] Test referencyjny offline. Wbudowany riff DI, Clean, Crunch i Brown, 48 kHz, bufory 64/128/256. Test porównuje poziomy RMS i szczytowe z poprzednim silnikiem oraz próbki między rozmiarami bufora.
- [x] Play w trybie PC. Po włączeniu EQ można porównać Pre i Post nad torem. Przełącznik steruje istniejącą pozycją EQ w presecie. Przeciąganie pozostaje dostępne. Zapis, cofanie i ponawianie korzystają z historii presetu.
- [x] Osobny stan filtrów EQ przed i za wzmacniaczem oraz płynne przejście. W teście 196 Hz szczyt po filtrze górnoprzepustowym 4 kHz względem sygnału zmalał z −18,0 do −65,1 dB przy przejściu na Pre i z −43,7 do −81,1 dB przy powrocie na Post.
- [ ] Pomiary na fizycznym interfejsie, odsłuch gitarowy i testy na innych systemach.
- [x] Pierwsza wersja dokumentu PC. Opcjonalne pole `studio` w JSON presetu zawiera `version: 1` i uporządkowaną listę `delays`. Każdy blok ma własny identyfikator, model, bypass, czas, sprzężenie i poziom efektu. Starsze presety otwierają się z pustą listą. Nieobsługiwane wersje są zachowywane bez edycji.
- [x] PC FX → Studio rack. Do czterech dodatkowych delayów stereo za pogłosem presetu, przed globalnymi efektami stereo. Dodawanie, kopiowanie, zmiana kolejności strzałkami, bypass, usuwanie i osobna historia cofania. A/B korzysta ze wspólnego zestawu. Zmiana modelu lub kolejności przełącza cały zestaw w 10 ms i wygasza poprzednie powtórzenia.
- [x] Studio rack v2. W dowolnej kolejności można połączyć cztery bloki z sześciu kategorii. Dostępne są delay, przester, kompresor, trzypasmowy EQ, modulacja i pogłos. Przeciąganie numerowanego uchwytu lub strzałki zmieniają kolejność wewnątrz sekcji. Każdy blok ma trzy niezależne parametry.
- [x] Odczyt danych z wersji 1 i zapis w wersji 2 przy zapisie presetu. Pole `studio.blocks` zawiera obiekty z polami `id`, `kind`, `model`, `enabled` i `values`. Kolejność i jednostki trzech wartości określa `Kind::controls` w `crates/haze-dsp/src/rack.rs`. Nieznane wersje dokumentu pozostają bez zmian.
- [x] Odwołania do NAM i kolumny IR w presecie (pola `studio.nam` i `studio.ir`). PC FX → Studio rack → Pin current / Unpin. Plik z biblioteki zapisywany jest nazwą, plik spoza niej pełną ścieżką. Preset bez przypięcia korzysta z globalnego wyboru. Brakujący plik zostaje w presecie, gra wbudowany model, a Locate pozwala wskazać nowy. Ładowanie w działającym silniku audio nie ma testu automatycznego.
- [x] Pozycja bloku racka: Pre amp (mono, przed wzmacniaczem) albo Post amp (stereo). Pole `pre` w bloku, brak pola oznacza Post. Nowy Drive i Compressor domyślnie Pre. Lista pokazuje bloki w kolejności sygnału.
- [x] Etap 2, mikser IR: PC FX → Cab mix. Drugi IR z biblioteki, poziom A i B, polaryzacja i opóźnienie B (0–5 ms), filtry dolno- i górnoprzepustowe, solo A/B. Oba IR są miksowane w jeden poza wątkiem audio. Pole `studio.cab` w presecie.
- [ ] Panorama IR (wymaga stereo za kolumną, razem z etapem 3), mikrofony i udział pomieszczenia.
- [x] Etap 3, pierwsza wersja: PC FX → Dual amp. Split za efektami Pre, druga gałąź z drive, wzmacniaczem (modelowany, NAM albo czysty DI) i kolumną. Mikser stereo z poziomem, panoramą, mute, solo, miernikami, odwróceniem i opóźnieniem B, przed delayem i pogłosem presetu. Pole `studio.dual`. Latencja resamplingu NAM jest wyrównywana, przesunięcie fazy filtrów modelowanego wzmacniacza względem NAM nie.
- [ ] Osobne efekty na gałęziach (dziś compressor, EQ, modulacja i jednostki presetu za wzmacniaczem działają tylko na A).
- [ ] Parametry wzmacniacza i kolumny w dokumencie.

Testy można powtórzyć poleceniami `cargo test -p haze-dsp --test studio -- --nocapture` oraz `cargo test -p katana-studio uitest::ui_flows`.
