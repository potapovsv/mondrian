# Наблюдения для обсуждения фазы 2

Это журнал идей и измерений, а не план реализации. До отдельного обсуждения фазы 2 изменения ограничиваются функциональной совместимостью и корректностью.

## Измеренные случаи

### Warehouse CrossJoin

Запрос содержит `Warehouse.Members × Store State.Members × Store Type.Members` и две меры.

- 61 член Warehouse, 10 членов Store State, 6 членов Store Type.
- 3 660 позиций строк, 7 320 ячеек.
- Исходный evaluator формировал отдельный SQL-запрос для каждой ячейки.
- Последовательная версия находилась на этом запросе более 10 минут.
- Ограниченная параллельная загрузка `buffered(8)` выполнила его за 45 секунд на локальном MySQL.
- Значения PrevMember fixtures после параллельной загрузки совпали с Java expected.

Вывод: параллелизм уменьшает время ожидания, но число SQL-запросов остаётся прежним. Основной кандидат для фазы 2 — batching и сегментная загрузка, а не дальнейшее увеличение параллелизма.

## Текущие точки затрат

- `mondrian-rolap` материализует оси и ячейки в `Vec`, затем вычисляет stored measure отдельным aggregate SQL для каждого контекста.
- Calculated members и функции Filter/Order/TopCount повторно вычисляют значения одних и тех же контекстов.
- Локальный cell cache использует SQL-строку как ключ и очищается целиком при достижении 10 000 записей.
- `mondrian-cache` уже содержит immutable segments и потокобезопасные индексы, но ещё не подключён к execution path.
- `mondrian-batch` уже умеет coalescing CellRequest, Grouping Sets и single-flight SegmentLoader, но реальный ROLAP adapter ещё не подключён.
- `mondrian-agg` распознаёт aggregate tables, но execution пока всегда использует fact relation.
- Иерархии загружаются целиком по уровням. Это упрощает навигацию, но требует отдельной оценки на high-cardinality dimensions.

## Кандидаты для обсуждения фазы 2

1. Подключить CellRequest → Batch → Segment → Cache как основной путь stored measures.
2. Заменить per-cell SQL на Grouping Sets там, где диалект поддерживает их, и на ограниченное число detailed/summary statements для остальных диалектов.
3. Добавить lookup покрывающих сегментов, rollup и deduplication in-flight loads.
4. Подключить aggregate-table recognition к SQL planner с обязательной differential-проверкой результатов.
5. Выполнять native TopCount/Filter только при доказанной эквивалентности evaluator-семантики.
6. Сделать parallelism настраиваемым через свойства Mondrian и ограничить его pool/DB capacity.
7. Добавить benchmarks после функционального baseline: latency, SQL count, bytes read, allocations, cache hit ratio.

## Ограничения для фазы 2

- Сначала должен быть завершён функциональный compatibility baseline.
- Любая оптимизация сравнивается с Java/Rust reference на одних данных и запросах.
- Нельзя менять null/empty, solve order, role constraints, ordering или CellOrdinal ради производительности.
- Изменения архитектуры и компромиссы memory/latency обсуждаются до начала реализации.

## Вопросы к обсуждению фазы 2

- Какие СУБД являются обязательными для оптимизированного execution path?
- Какие целевые latency и memory limits важны для типовых запросов?
- Нужен ли внешний/distributed SegmentCache?
- Какие публичные Rust API должны оставаться стабильными?
