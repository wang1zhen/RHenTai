//! Synthetic, sanitized HTML/JSON fixtures for B2 parser and network integration tests.
//! All IDs, tokens, titles, usernames, and URLs are completely synthetic.
#![allow(dead_code)]

pub const GALLERY_LIST_COMPACT_PAGE_1: &str = r##"<!DOCTYPE html>
<html>
<head><title>Synthetic Gallery List</title></head>
<body>
<div class="ido">
  <p class="ip">Found 42 results.</p>
  <div class="searchnav">
    <div><a id="uprev" href="https://e-hentai.org/?prev=2000001">Prev</a></div>
    <div><a id="unext" href="https://e-hentai.org/?next=2000002">Next</a></div>
  </div>
  <table class="itg gltc">
    <tbody>
      <tr><th>Category</th><th>Published</th><th>Title</th><th>Uploader</th></tr>
      <tr>
        <td class="gl1c glcat"><div class="cn">Manga</div></td>
        <td class="gl2c">
          <div class="glthumb">
            <div><img src="https://ehgt.org/t/aa/bb/aabbcc01_l.jpg" style="height:280px;width:200px" /></div>
          </div>
          <div>
            <div id="posted_2000001" style="border-color:#f00;" title="Favorites 1">2026-10-01 12:00</div>
            <div class="ir" style="background-position:-16px -1px;opacity:1"></div>
          </div>
        </td>
        <td class="gl3c glname">
          <a href="https://e-hentai.org/g/2000001/abcdef0123/">
            <div class="glink">Synthetic Manga Alpha</div>
            <div>
              <div class="gt" title="language:english">english</div>
              <div class="gt" title="parody:original">original</div>
            </div>
          </a>
        </td>
        <td class="gl4c glhide">
          <div><a href="https://e-hentai.org/uploader/synth_author_1">synth_author_1</a></div>
          <div>24 pages</div>
        </td>
      </tr>
      <tr>
        <td class="gl1c glcat"><div class="cn">Doujinshi</div></td>
        <td class="gl2c">
          <div class="glthumb">
            <div><img data-src="https://ehgt.org/t/cc/dd/ccddff02_l.jpg" style="height:290px;width:200px" /></div>
          </div>
          <div>
            <div id="posted_2000002">2026-10-02 15:30</div>
            <div class="ir" style="background-position:0px -21px;opacity:1"></div>
          </div>
        </td>
        <td class="gl3c glname">
          <a href="https://e-hentai.org/g/2000002/123456789a/">
            <div class="glink">Synthetic Doujinshi Beta</div>
            <div>
              <div class="gt" title="language:japanese">japanese</div>
            </div>
          </a>
        </td>
        <td class="gl4c glhide">
          <div><a href="https://e-hentai.org/uploader/synth_author_2">synth_author_2</a></div>
          <div>18 pages</div>
        </td>
      </tr>
    </tbody>
  </table>
</div>
</body>
</html>
"##;

pub const GALLERY_LIST_LAST_PAGE: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="ido">
  <p class="ip">Showing 1 result.</p>
  <div class="searchnav">
    <div><a id="uprev" href="https://e-hentai.org/?prev=2000005">Prev</a></div>
    <div><span id="unext">Next</span></div>
  </div>
  <table class="itg gltc">
    <tbody>
      <tr>
        <td class="gl1c glcat"><div class="cn">Non-H</div></td>
        <td class="gl2c">
          <div class="glthumb"><div><img src="https://ehgt.org/t/11/22/112233_l.jpg" /></div></div>
          <div>
            <div id="posted_2000005">2026-10-05 09:00</div>
            <div class="ir" style="background-position:0px -1px;opacity:1"></div>
          </div>
        </td>
        <td class="gl3c glname">
          <a href="https://e-hentai.org/g/2000005/fedcba9876/">
            <div class="glink">Synthetic Last Page Gallery</div>
          </a>
        </td>
        <td class="gl4c glhide">
          <div><a href="https://e-hentai.org/uploader/synth_author_3">synth_author_3</a></div>
          <div>10 pages</div>
        </td>
      </tr>
    </tbody>
  </table>
</div>
</body>
</html>
"##;

pub const GALLERY_LIST_EMPTY_RESULTS: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="ido">
  <p class="ip">No hits found</p>
</div>
</body>
</html>
"##;

pub const GALLERY_DETAIL_RATED_WITH_COMMENTS: &str = r##"<!DOCTYPE html>
<html>
<head><title>Synthetic Detail Page</title></head>
<body>
<script type="text/javascript">
var gid = 3000101;
var token = "a1b2c3d4e5";
var apiuid = 889900;
var apikey = "synth_secret_apikey_778899";
var average_rating = 4.65;
var display_rating = 4.50;
</script>
<div class="gm">
  <div id="gd1"><div style="width:250px; height:350px; background:transparent url(https://ehgt.org/t/fe/dc/cover3000101.jpg) 0 0 no-repeat"></div></div>
  <div id="gd2">
    <h1 id="gn">Synthetic Gallery Detail Title</h1>
    <h1 id="gj">合成ギャラリー詳細タイトル</h1>
  </div>
  <div id="gd3">
    <div id="gdc"><div class="cs">Manga</div></div>
    <div id="gdn"><a href="https://e-hentai.org/uploader/synth_uploader">synth_uploader</a></div>
    <div id="gdd">
      <table>
        <tbody>
          <tr><td class="gdt1">Posted:</td><td class="gdt2">2026-10-10 18:00</td></tr>
          <tr><td class="gdt1">Parent:</td><td class="gdt2">None</td></tr>
          <tr><td class="gdt1">Visible:</td><td class="gdt2">Yes</td></tr>
          <tr><td class="gdt1">Language:</td><td class="gdt2">English &nbsp;<span class="halp">TR</span></td></tr>
          <tr><td class="gdt1">File Size:</td><td class="gdt2">45.2 MiB</td></tr>
          <tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr>
          <tr><td class="gdt1">Favorited:</td><td class="gdt2" id="favcount">128 times</td></tr>
        </tbody>
      </table>
    </div>
    <div id="grt">
      <div id="grt1">Rating:</div>
      <div id="grt2">
        <div id="rating_image" class="ir irb" style="background-position:-16px -21px; opacity:1"></div>
      </div>
      <div id="grt3"><span id="rating_count">56</span> (<span id="rating_label">Average: 4.65</span>)</div>
    </div>
    <div id="gdf">
      <div id="fav"><div class="i" style="background-position:0px -21px"></div></div>
      <a id="favoritelink" href="https://e-hentai.org/favorites.php?favcat=1">Favorites 1</a>
    </div>
  </div>
  <div id="gd4">
    <div id="taglist">
      <table>
        <tbody>
          <tr>
            <td class="tc">language:</td>
            <td>
              <div id="td_language:english" class="gt"><a id="ta_language:english" href="https://e-hentai.org/tag/language:english">english</a></div>
              <div id="td_language:translated" class="gt"><a id="ta_language:translated" href="https://e-hentai.org/tag/language:translated">translated</a></div>
            </td>
          </tr>
          <tr>
            <td class="tc">artist:</td>
            <td>
              <div id="td_artist:synth_artist_one" class="gt"><a id="ta_artist:synth_artist_one" href="https://e-hentai.org/tag/artist:synth_artist_one">synth artist one</a></div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</div>
<div class="gtb">
  <p class="gpc">Showing 1 - 2 of 42 images</p>
  <table class="ptt">
    <tbody>
      <tr>
        <td class="ptds"><a href="https://e-hentai.org/g/3000101/a1b2c3d4e5/?p=0">1</a></td>
        <td><a href="https://e-hentai.org/g/3000101/a1b2c3d4e5/?p=1">2</a></td>
        <td><a href="https://e-hentai.org/g/3000101/a1b2c3d4e5/?p=2">3</a></td>
      </tr>
    </tbody>
  </table>
</div>
<div id="gdt" class="gt200">
  <a href="https://e-hentai.org/s/1111111111/3000101-1">
    <div title="Page 1: 001.jpg" style="width:200px; height:280px; background:transparent url(https://ehgt.org/m/3000101/thumb0.jpg) -0px 0 no-repeat"></div>
  </a>
  <a href="https://e-hentai.org/s/2222222222/3000101-2">
    <div title="Page 2: 002.jpg" style="width:200px; height:280px; background:transparent url(https://ehgt.org/m/3000101/thumb0.jpg) -200px 0 no-repeat"></div>
  </a>
</div>
<div id="cdiv" class="gm">
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 10 October 2026, 18:05 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=1001">synth_uploader</a></div>
      <div class="c4 nosel">[Uploader Comment]</div>
    </div>
    <div class="c6" id="comment_0">Uploader note line 1.<br/>Line 2 with <b>bold text</b> and <script>alert("xss")</script> safe link <a href="https://e-hentai.org/g/1/0123456789/">ref</a>.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 11 October 2026, 09:15 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=2002">reader_alice</a></div>
      <div class="c5 nosel">Score <span id="comment_score_501">+12</span></div>
    </div>
    <div class="c6" id="comment_501">Great translation!<br/><br/>Thanks for sharing &amp; uploading.</div>
    <div class="c8">Last edited on <strong>11 October 2026, 10:00</strong>.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 12 October 2026, 11:30</div>
    </div>
    <div class="c6" id="comment_502"><div>Comment with missing author link and no score span.<style>body{display:none}</style></div></div>
  </div>
</div>
</body>
</html>
"##;

pub const GALLERY_DETAIL_UNRATED: &str = r##"<!DOCTYPE html>
<html>
<body>
<script type="text/javascript">
var gid = 3000102;
var token = "b2c3d4e5f6";
var apiuid = -1;
var apikey = "";
</script>
<div class="gm">
  <div id="gd1"><div style="width:250px; height:350px; background:url(https://ehgt.org/t/cover2.jpg)"></div></div>
  <div id="gd2"><h1 id="gn">Unrated Gallery Title</h1><h1 id="gj"></h1></div>
  <div id="gd3">
    <div id="gdc"><div class="cs">Artist CG</div></div>
    <div id="gdn"><a href="https://e-hentai.org/uploader/anon_up">anon_up</a></div>
    <div id="gdd">
      <table>
        <tbody>
          <tr><td class="gdt1">Posted:</td><td class="gdt2">2026-10-12 10:00</td></tr>
          <tr><td class="gdt1">Length:</td><td class="gdt2">8 pages</td></tr>
          <tr><td class="gdt1">Favorited:</td><td class="gdt2" id="favcount">Never</td></tr>
        </tbody>
      </table>
    </div>
    <div id="grt">
      <div id="grt2">
        <!-- Only 'ir' class (average display), NO personal rating class like irb/irg/irr/iry -->
        <div id="rating_image" class="ir" style="background-position:-16px -1px; opacity:1"></div>
      </div>
      <div id="grt3"><span id="rating_count">10</span> (<span id="rating_label">Average: 4.00</span>)</div>
    </div>
  </div>
</div>
<div id="gdt" class="gt200">
  <a href="https://e-hentai.org/s/3333333333/3000102-1">
    <div style="width:200px; height:280px; background:url(/m/3000102/thumb0.jpg) 0px 0px"></div>
  </a>
</div>
<div id="cdiv"></div>
</body>
</html>
"##;

pub const COMMENT_POST_ERROR_TOO_SHORT_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div id="gn">Synthetic Gallery Detail Title</div>
<div id="cdiv">
  <a id="chd"></a>
  <p class="br">Your comment is too short.</p>
</div>
</body>
</html>
"##;

pub const IMAGE_VIEWER_PAGE_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div id="i1">
  <h1>Synthetic Gallery Detail Title</h1>
  <div id="i2">
    <div class="sn">
      <a id="prev" href="https://e-hentai.org/s/1111111111/3000101-1">Prev</a>
      <div><span>2</span> / <span>42</span></div>
      <a id="next" href="https://e-hentai.org/s/3333333333/3000101-3">Next</a>
    </div>
  </div>
  <div id="i3">
    <a onclick="return load_image(3, '3333333333')">
      <img id="img" src="https://abc1234.hath.network/h/99887766/3000101-2.jpg" style="height:1600px;width:1120px" />
    </a>
  </div>
  <div id="i5"><div class="sb"><a href="https://e-hentai.org/g/3000101/a1b2c3d4e5/">Back to Gallery</a></div></div>
  <div id="i6">
    <div><a href="https://e-hentai.org/?f_shash=0123456789abcdef0123456789abcdef01234567">Search Similar</a></div>
    <div><a id="loadfail" onclick="return nl('98765-43210')">Click here if the image fails loading</a></div>
  </div>
</div>
</body>
</html>
"##;

pub const FAVORITES_PAGE_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="ido">
  <div class="nosel">
    <div class="fp"><div class="fps">12</div><div class="fpt">Favorites 0</div></div>
    <div class="fp"><div class="fps">5</div><div class="fpt">MangaRead</div></div>
    <div class="fp"><div class="fps">0</div><div class="fpt">Favorites 2</div></div>
    <div class="fp"><div class="fps">8</div><div class="fpt">Favorites 3</div></div>
    <div class="fp"><div class="fps">3</div><div class="fpt">Favorites 4</div></div>
    <div class="fp"><div class="fps">1</div><div class="fpt">Favorites 5</div></div>
    <div class="fp"><div class="fps">0</div><div class="fpt">Favorites 6</div></div>
    <div class="fp"><div class="fps">19</div><div class="fpt">Favorites 7</div></div>
    <div class="fp"><div class="fps">2</div><div class="fpt">Favorites 8</div></div>
    <div class="fp"><div class="fps">4</div><div class="fpt">BestOf</div></div>
    <div class="fp fps_all"><div>Show All Favorites</div></div>
  </div>
  <p class="ip">Showing 1 result.</p>
  <table class="itg gltc">
    <tbody>
      <tr>
        <td class="gl1c glcat"><div class="cn">Manga</div></td>
        <td class="gl2c">
          <div class="glthumb"><div><img src="https://ehgt.org/t/aa/bb/aabbcc01_l.jpg" /></div></div>
          <div>
            <div id="posted_2000001" style="border-color:#f00;" title="MangaRead">2026-10-01 12:00</div>
            <div class="ir" style="background-position:-16px -1px;opacity:1"></div>
          </div>
        </td>
        <td class="gl3c glname">
          <a href="https://e-hentai.org/g/2000001/abcdef0123/">
            <div class="glink">Synthetic Manga Alpha</div>
          </a>
        </td>
        <td class="gl4c glhide">
          <div>24 pages</div>
        </td>
      </tr>
    </tbody>
  </table>
</div>
</body>
</html>
"##;

pub const GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><title>Synthetic Detail Page</title></head>
<body>
<script type="text/javascript">
var gid = 3000101;
var token = "a1b2c3d4e5";
var apiuid = 777001;
var apikey = "synth_secret_apikey_778899";
var average_rating = 4.65;
var display_rating = 4.50;
</script>
<div class="gm">
  <div id="gd1"><div style="width:250px; height:350px; background:transparent url(https://ehgt.org/t/fe/dc/cover3000101.jpg) 0 0 no-repeat"></div></div>
  <div id="gd2">
    <h1 id="gn">Synthetic Gallery Detail Title</h1>
    <h1 id="gj">合成ギャラリー詳細タイトル</h1>
  </div>
  <div id="gd3">
    <div id="gdc"><div class="cs">Manga</div></div>
    <div id="gdn"><a href="https://e-hentai.org/uploader/synth_uploader">synth_uploader</a></div>
    <div id="gdd">
      <table>
        <tbody>
          <tr><td class="gdt1">Posted:</td><td class="gdt2">2026-10-10 18:00</td></tr>
          <tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr>
          <tr><td class="gdt1">Favorited:</td><td class="gdt2" id="favcount">128 times</td></tr>
        </tbody>
      </table>
    </div>
    <div id="grt">
      <div id="grt2"><div id="rating_image" class="ir irb" style="background-position:-16px -21px; opacity:1"></div></div>
      <div id="grt3"><span id="rating_count">56</span> (<span id="rating_label">Average: 4.65</span>)</div>
    </div>
  </div>
</div>
<div id="gdt" class="gt200">
  <a href="https://e-hentai.org/s/1111111111/3000101-1">
    <div title="Page 1: 001.jpg" style="width:200px; height:280px; background:transparent url(https://ehgt.org/m/3000101/thumb0.jpg) -0px 0 no-repeat"></div>
  </a>
</div>
<div id="cdiv" class="gm">
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 10 October 2026, 18:05 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=1001">synth_uploader</a></div>
      <div class="c4 nosel">[Uploader Comment]</div>
    </div>
    <div class="c6" id="comment_0">Uploader note line 1.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 11 October 2026, 09:15 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=2002">reader_alice</a></div>
      <div class="c5 nosel">Score <span id="comment_score_501">+12</span></div>
    </div>
    <div class="c6" id="comment_501">Great translation!<br/><br/>Thanks for sharing &amp; uploading.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 12 October 2026, 11:30</div>
    </div>
    <div class="c6" id="comment_502"><div>Comment with missing author link and no score span.</div></div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 20 October 2026, 22:00 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=777001">synth_user_777001</a></div>
      <div class="c4 nosel">[<a href="#c503" onclick="edit_comment(503); return false">Edit</a>]</div>
    </div>
    <div class="c6" id="comment_503">This is a valid comment with more than 10 chars!</div>
  </div>
</div>
</body>
</html>
"##;

pub const GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><title>Synthetic Detail Page</title></head>
<body>
<script type="text/javascript">
var gid = 3000101;
var token = "a1b2c3d4e5";
var apiuid = 777001;
var apikey = "synth_secret_apikey_778899";
</script>
<div class="gm">
  <div id="gd1"><div style="width:250px; height:350px; background:transparent url(https://ehgt.org/t/fe/dc/cover3000101.jpg) 0 0 no-repeat"></div></div>
  <div id="gd2">
    <h1 id="gn">Synthetic Gallery Detail Title</h1>
    <h1 id="gj"></h1>
  </div>
  <div id="gd3">
    <div id="gdc"><div class="cs">Manga</div></div>
    <div id="gdn"><a href="https://e-hentai.org/uploader/synth_uploader">synth_uploader</a></div>
    <div id="gdd">
      <table>
        <tbody>
          <tr><td class="gdt1">Posted:</td><td class="gdt2">2026-10-10 18:00</td></tr>
          <tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr>
        </tbody>
      </table>
    </div>
  </div>
</div>
<div id="gdt" class="gt200">
  <a href="https://e-hentai.org/s/1111111111/3000101-1">
    <div title="Page 1: 001.jpg" style="width:200px; height:280px; background:transparent url(https://ehgt.org/m/3000101/thumb0.jpg) -0px 0 no-repeat"></div>
  </a>
</div>
<div id="cdiv" class="gm">
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 10 October 2026, 18:05 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=1001">synth_uploader</a></div>
      <div class="c4 nosel">[Uploader Comment]</div>
    </div>
    <div class="c6" id="comment_0">Uploader note line 1.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 11 October 2026, 09:15 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=777001">synth_user_777001</a></div>
      <div class="c4 nosel">[<a href="#c501" onclick="edit_comment(501); return false">Edit</a>]</div>
    </div>
    <div class="c6" id="comment_501">Earlier comment from current user.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 12 October 2026, 11:30</div>
    </div>
    <div class="c6" id="comment_502"><div>Comment with missing author link and no score span.</div></div>
  </div>
</div>
</body>
</html>
"##;

pub const GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><title>Synthetic Detail Page</title></head>
<body>
<script type="text/javascript">
var gid = 3000101;
var token = "a1b2c3d4e5";
var apiuid = 777001;
var apikey = "synth_secret_apikey_778899";
</script>
<div class="gm">
  <div id="gd1"><div style="width:250px; height:350px; background:transparent url(https://ehgt.org/t/fe/dc/cover3000101.jpg) 0 0 no-repeat"></div></div>
  <div id="gd2">
    <h1 id="gn">Synthetic Gallery Detail Title</h1>
    <h1 id="gj"></h1>
  </div>
  <div id="gd3">
    <div id="gdc"><div class="cs">Manga</div></div>
    <div id="gdn"><a href="https://e-hentai.org/uploader/synth_uploader">synth_uploader</a></div>
    <div id="gdd">
      <table>
        <tbody>
          <tr><td class="gdt1">Posted:</td><td class="gdt2">2026-10-10 18:00</td></tr>
          <tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr>
        </tbody>
      </table>
    </div>
  </div>
</div>
<div id="gdt" class="gt200">
  <a href="https://e-hentai.org/s/1111111111/3000101-1">
    <div title="Page 1: 001.jpg" style="width:200px; height:280px; background:transparent url(https://ehgt.org/m/3000101/thumb0.jpg) -0px 0 no-repeat"></div>
  </a>
</div>
<div id="cdiv" class="gm">
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 10 October 2026, 18:05 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=1001">synth_uploader</a></div>
      <div class="c4 nosel">[Uploader Comment]</div>
    </div>
    <div class="c6" id="comment_0">Uploader note line 1.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 11 October 2026, 09:15 by: &nbsp; <a href="https://forums.e-hentai.org/index.php?showuser=777001">synth_user_777001</a></div>
      <div class="c4 nosel">[<a href="#c501" onclick="edit_comment(501); return false">Edit</a>]</div>
    </div>
    <div class="c6" id="comment_501">Earlier comment from current user.<br/><br/>Appended follow-up note after initial review.</div>
    <div class="c8">Last edited on <strong>20 October 2026, 22:05</strong>.</div>
  </div>
  <div class="c1">
    <div class="c2">
      <div class="c3">Posted on 12 October 2026, 11:30</div>
    </div>
    <div class="c6" id="comment_502"><div>Comment with missing author link and no score span.</div></div>
  </div>
</div>
</body>
</html>
"##;

pub const FAVORITE_POPUP_SUCCESS_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><script type="text/javascript">
window.opener.location.reload();
window.close();
</script></head>
<body></body>
</html>
"##;

pub const FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><script type="text/javascript">
window.opener.alert("Favorites update failed");
window.close();
</script></head>
<body></body>
</html>
"##;

pub const FAVORITE_POPUP_UNKNOWN_OPENER_CALL_SCRIPT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><script type="text/javascript">
window.opener.notifyFavoriteFailure();
window.close();
</script></head>
<body></body>
</html>
"##;

pub const FAVORITE_POPUP_APPLIED_CAT3_FORM_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<form id="galpop" method="post" action="https://e-hentai.org/gallerypopups.php?gid=3000101&amp;t=a1b2c3d4e5&amp;act=addfav">
  <div class="nosel">
    <input type="radio" name="favcat" value="0" /> Favorites 0
    <input type="radio" name="favcat" value="1" /> Favorites 1
    <input type="radio" name="favcat" value="3" checked="checked" /> Favorites 3
    <input type="radio" name="favcat" value="favdel" /> Delete from Favorites
  </div>
  <div>
    <textarea name="favnote">synth note</textarea>
    <input type="submit" name="apply" value="Apply Changes" />
    <input type="hidden" name="update" value="1" />
  </div>
</form>
</body>
</html>
"##;

pub const FAVORITE_POPUP_APPLIED_CAT3_EMPTY_NOTE_FORM_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<form id="galpop" method="post" action="https://e-hentai.org/gallerypopups.php?gid=3000101&amp;t=a1b2c3d4e5&amp;act=addfav">
  <div class="nosel">
    <input type="radio" name="favcat" value="0" /> Favorites 0
    <input type="radio" name="favcat" value="1" /> Favorites 1
    <input type="radio" name="favcat" value="3" checked="checked" /> Favorites 3
    <input type="radio" name="favcat" value="favdel" /> Delete from Favorites
  </div>
  <div>
    <textarea name="favnote"></textarea>
    <input type="submit" name="apply" value="Apply Changes" />
    <input type="hidden" name="update" value="1" />
  </div>
</form>
</body>
</html>
"##;

pub const FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<form id="galpop" method="post" action="https://e-hentai.org/gallerypopups.php?gid=3000101&amp;t=a1b2c3d4e5&amp;act=addfav">
  <div class="nosel">
    <input type="radio" name="favcat" value="0" /> Favorites 0
    <input type="radio" name="favcat" value="1" /> Favorites 1
    <input type="radio" name="favcat" value="3" checked="checked" /> Favorites 3
    <input type="radio" name="favcat" value="favdel" /> Delete from Favorites
  </div>
  <div>
    <textarea name="favnote">synth note</textarea>
    <input type="submit" name="apply" value="Apply Changes" />
    <input type="hidden" name="update" value="1" />
  </div>
</form>
<script type="text/javascript">window.opener.alert("Favorites update failed");window.close();</script>
</body>
</html>
"##;

pub const FAVORITE_POPUP_HELPER_CLOSE_FUNCTION_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><script type="text/javascript">
function closePopup() { window.close(); }
</script></head>
<body></body>
</html>
"##;

pub const FAVORITE_POPUP_CLOSE_SCRIPT_WITH_FAILURE_TEXT_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><script type="text/javascript">
window.opener.location.reload();
window.close();
</script></head>
<body><div>Could not save favorite note</div></body>
</html>
"##;

pub const FAVORITE_POPUP_REMOVED_FORM_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<form id="galpop" method="post" action="https://e-hentai.org/gallerypopups.php?gid=3000101&amp;t=a1b2c3d4e5&amp;act=addfav">
  <div class="nosel">
    <input type="radio" name="favcat" value="0" /> Favorites 0
    <input type="radio" name="favcat" value="1" /> Favorites 1
    <input type="radio" name="favcat" value="3" /> Favorites 3
  </div>
  <div>
    <textarea name="favnote"></textarea>
    <input type="submit" name="apply" value="Add to Favorites" />
    <input type="hidden" name="update" value="1" />
  </div>
</form>
</body>
</html>
"##;

pub const FAVORITE_POPUP_UNAPPLIED_EDIT_FORM_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<form id="galpop" method="post" action="https://e-hentai.org/gallerypopups.php?gid=3000101&amp;t=a1b2c3d4e5&amp;act=addfav">
  <div class="nosel">
    <input type="radio" name="favcat" value="0" /> Favorites 0
    <input type="radio" name="favcat" value="1" checked="checked" /> Favorites 1
    <input type="radio" name="favcat" value="3" /> Favorites 3
    <input type="radio" name="favcat" value="favdel" /> Delete from Favorites
  </div>
  <div>
    <textarea name="favnote">old note</textarea>
    <input type="submit" name="apply" value="Apply Changes" />
    <input type="hidden" name="update" value="1" />
  </div>
</form>
</body>
</html>
"##;

pub const FAVORITE_POPUP_EXPLICIT_ERROR_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="d">
  <p class="br">Favorites update failed: gallery is locked.</p>
</div>
</body>
</html>
"##;

pub const FAVORITE_POPUP_UNKNOWN_TEXT_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div>Favorites update failed</div>
</body>
</html>
"##;

pub const ERROR_LOGIN_REQUIRED_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="errorwrap">
  <p>This page requires you to log on.</p>
  <form action="https://forums.e-hentai.org/index.php?act=Login" method="post">
    <input type="text" name="UserName" />
    <input type="password" name="PassWord" />
    <input type="submit" name="ipb_login_submit" value="Login!" />
  </form>
</div>
</body>
</html>
"##;

pub const ERROR_QUOTA_EXCEEDED_HTML: &str =
    "You have exceeded your image viewing limits. Note that you can reset these limits on the Home page.";

pub const ERROR_IP_BANNED_HTML: &str =
    "Your IP address has been temporarily banned for excessive pageloads which indicates that you are using automated mirroring/harvesting software. The ban expires in 2 hours.";

pub const ERROR_CONTENT_WARNING_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="warnbox">
  <h1>Content Warning</h1>
  <p>This gallery has been flagged as Offensive For Everyone.</p>
  <p><a href="?nw=session">View Gallery</a> | <a href="?nw=always">Never Warn Me Again</a></p>
</div>
</body>
</html>
"##;

pub const ERROR_GALLERY_REMOVED_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div class="d">
  <p>This gallery is unavailable due to a copyright claim by Synthetic Studio.</p>
</div>
</body>
</html>
"##;

pub const ERROR_CAPTCHA_HTML: &str = r##"<!DOCTYPE html>
<html>
<head><title>Attention Required! | Cloudflare</title></head>
<body>
<div class="cf-chl-bypass">Please complete the security check to access the site.</div>
</body>
</html>
"##;

pub const UNKNOWN_STRUCTURE_HTML: &str = r##"<!DOCTYPE html>
<html>
<body>
<div id="unexpected_layout">
  <p>Completely Redesigned Layout v99</p>
</div>
</body>
</html>
"##;
