# Choosing a ZIM

The archive decides what the agent can answer, so it is the first thing to check when a reply comes
back empty. The default is a selection, not an encyclopedia: 20,144 climate change articles in
English. Ask who invented electricity and nothing comes back, because no article on Tesla is in
there. Counted against the running default:

| Search pattern | Hits |
| --- | --- |
| `electricity` | 3 |
| `electricity generation` | 3 |
| `électricité` | 1, and it is "G8 Climate Change Roundtable" |
| `Nikola Tesla` | 0 |
| `qui a inventé l'électricité` | 0 |

Two traps hide in that table. Kiwix indexes full text in the language of the archive, so a French
question finds nothing in an English one even on a subject it covers well. The system prompt asks the
model to answer in the language of the question and says nothing about which language to search in,
so a small model will query in the wrong one and read the empty result as an answer. And a subject
the corpus never heard of returns zero rather than something approximate, which is the intended
behaviour for an offline library but reads like a broken agent.

The variant suffix matters as much as the subject. `mini` keeps only the lead section of each
article: the sample above is 1,911 characters of text, and chat mode truncates `get_article` at
2,000, so a whole `mini` article fits in one page and the model never sees a body. `nopic` carries
the full text without images, `maxi` adds the images.

Before blaming the tool loop, ask the archive directly:

```bash
curl -s 'http://localhost:8080/search?pattern=electricity&format=xml&pageLength=3'
```

Sizes below are from the 2026 dumps listed at <https://download.kiwix.org/zim/wikipedia/>, where the
dates move on:

| Archive | Size | Contents |
| --- | --- | --- |
| `wikipedia_en_climate-change_mini_2026-07.zim` | 12 MB | the default, lead sections only |
| `wikipedia_en_climate-change_maxi_2026-07.zim` | 207 MB | same selection, full articles and images |
| `wikipedia_en_simple_all_mini_2026-05.zim` | 447 MB | all of Simple English Wikipedia, lead sections |
| `wikipedia_en_simple_all_nopic_2026-05.zim` | 937 MB | all of Simple English Wikipedia, full text |
| `wikipedia_en_all_mini_2026-06.zim` | 12 GB | all of English Wikipedia, lead sections |
| `wikipedia_en_all_nopic_2026-06.zim` | 49 GB | all of English Wikipedia, full text |
| `wikipedia_en_all_maxi_2026-02.zim` | 115 GB | all of English Wikipedia with images |

Simple English is the useful middle ground: a general encyclopedia that does answer who invented
electricity, under a gigabyte, in prose short enough for a small model to summarise.

Installing another one is a download and a restart:

```bash
curl -L --output-dir zim -O \
  https://download.kiwix.org/zim/wikipedia/wikipedia_en_simple_all_nopic_2026-05.zim
ZIM_FILE=wikipedia_en_simple_all_nopic_2026-05.zim docker compose up -d kiwix
```

`ZIM_FILE` holds a filename, not a path, because `zim/` is mounted at `/data` and that is the
container's working directory. Write the line in `.env` to make it the default of every `up`.

Whitespace splits `ZIM_FILE`, so one server can carry several archives:

```bash
ZIM_FILE="wikipedia_en_climate-change_maxi_2026-07.zim wikipedia_en_simple_all_nopic_2026-05.zim" \
  docker compose up -d kiwix
```

`list_books` then returns both, and the model narrows a search with `book`. One caveat: the book name
comes from inside the archive rather than from the filename, so two dumps of the same corpus both
answer to `wikipedia_en_climate-change` and `book` cannot tell them apart. Keep one date per corpus.

Archive size is not memory. kiwix-serve maps the file instead of loading it, and sits at 15 MB of its
64 MB cap while serving the 12 MB default. A large archive should mean more page cache churn under
the cap set in [doc/docker.md](docker.md) rather than a larger resident set, though nothing here
measured that. Disk is the real cost, which is why `zim/` is git-ignored.
