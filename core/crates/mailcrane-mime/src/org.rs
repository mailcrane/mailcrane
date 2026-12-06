//! Registrable domains without the Public Suffix List (#1169, #1172).
//!
//! [`known_registrable_domain`] is the hand half of where JMAP credentials
//! may go (`mailcrane-jmap`'s `http::sends_credentials` also reads the
//! bundled Public Suffix List, #1678, and refuses a generic second label
//! through [`is_hand_listed_suffix`], #1695), and fails closed: it names a
//! host's registrable domain only when the suffix
//! above it is one we positively know (a TLD in [`SINGLE_LABEL_TLDS`], or a
//! suffix in [`TWO_LABEL_SUFFIXES`]), and `None` otherwise, so an unknown
//! suffix such as `biz.pl`, `ca.us` or `xx.yy` never joins two registrants.
//! Under a shared hosting suffix in [`HOSTING_SUFFIXES`] (`herokuapp.com`,
//! `pages.dev`) it is `None` too, so no two tenants are one site (#1191).
//!
//! The sender checks in `auth.rs` use their own `org_domain` (#1167), which
//! shares [`TWO_LABEL_SUFFIXES`] and [`HOSTING_SUFFIXES`] from here and also
//! splits a generic second label under a two-letter TLD (`a.com.pl` and
//! `b.com.pl` differ).
//!
//! This file has no dependencies: `mailcrane-jmap`, which doesn't depend on
//! this crate, includes the same file (`#[path]`), so both crates read one
//! copy of the lists.
//!
//! Known gaps: the list holds the common hosting, dynamic-DNS and
//! free-subdomain suffixes (DuckDNS, No-IP, DynDNS, Shopify, ngrok and
//! others, #1257), not the whole private section of the Public Suffix List.
//! `auth::org_domain` now reads the whole list, vendored in this crate
//! (#1263), so the sender, link and display-name checks keep
//! `alice.github.io` and `mallory.github.io` apart. [`known_registrable_domain`]
//! still reads only the lists here: the other private suffixes under a
//! listed TLD (`pythonanywhere.com`) count as ordinary registrable domains
//! for it, and under a TLD we don't list (`github.io`) it names no
//! registrable domain at all. The gates that hand out credentials don't
//! use it alone: `mailcrane-jmap`'s `sends_credentials` and
//! `mailcrane-core`'s `mx::site` also read the Public Suffix List (#1651,
//! #1678), so `alice.pythonanywhere.com` and `evil.pythonanywhere.com`
//! are two sites there.
//! Shared domains the Public Suffix List doesn't name at all (FreeDNS's
//! `mooo.com`) stay one registrant whatever we do. Blogger's country
//! domains (`blogspot.de`, `blogspot.co.uk`) left the list, which keeps
//! only `blogspot.com`, so they aren't here either (#1252).

/// Public suffixes with two labels that are common in mail. A domain
/// directly under one of these is an organisational domain of its own.
pub const TWO_LABEL_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "com.au", "net.au", "org.au", "co.nz", "co.jp",
    "ne.jp", "or.jp", "com.br", "com.cn", "com.mx", "co.in", "co.za", "com.tr", "com.sg", "com.hk",
    "co.kr", "com.ar", "com.tw",
];

/// Top-level domains with no public suffix below them in the Public Suffix
/// List's ICANN section, so every name directly under one is a registrant.
/// Each was checked against that list; a TLD is added only after the same
/// check (`fr`, `se`, `int` or `me` have suffixes below them, so they aren't
/// here).
pub const SINGLE_LABEL_TLDS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "info", "biz", "app", "dev", "de", "nl", "ch", "eu",
];

/// Shared hosting suffixes whose names below are separate parties: anyone
/// can open a tenant (`alice.herokuapp.com`, `mallory.herokuapp.com`) for
/// free (#1191). Each sits under a TLD in [`SINGLE_LABEL_TLDS`] or a suffix
/// in [`TWO_LABEL_SUFFIXES`] (anywhere else there's no registrable domain
/// already), except the dynamic-DNS rules below, and each was checked
/// against the private section of the Public Suffix List on 3 Dec 2026
/// (version 2026-12-02_10-00-59_UTC).
/// `amazonaws.com` isn't an entry there itself, but its tenant entries
/// (`s3.amazonaws.com`, `*.compute-1.amazonaws.com` and more) all sit below
/// it, so it stands for them; `run.app` stands for `*.run.app`. The
/// deeper single-depth suffixes the list names under `eu.org` (its country
/// labels and `asso.eu.org`) and under `azurewebsites.net` (its region
/// labels such as `eastus-01`) are here too, so `alice.be.eu.org` is a
/// tenant of `be.eu.org`, while `alice.eu.org` keeps its subdomains.
/// The dynamic-DNS blocks at the end (#1257) were checked against version
/// 2026-12-02_10-00-59_UTC and are listed whole, rules under a TLD we don't
/// list (`ngrok.io`, `ddns.me`) included: [`known_registrable_domain`] is
/// already `None` there, but without them `auth::org_domain` would merge
/// their tenants (`alice.ngrok.io` and `mallory.ngrok.io` would be one
/// organisation, #1259 review).
pub const HOSTING_SUFFIXES: &[&str] = &[
    "herokuapp.com",
    "azurewebsites.net",
    "cloudapp.net",
    "cloudfront.net",
    "amazonaws.com",
    "s3.amazonaws.com",
    "elasticbeanstalk.com",
    "appspot.com",
    "blogspot.com",
    "firebaseapp.com",
    "web.app",
    "run.app",
    "netlify.app",
    "vercel.app",
    "onrender.com",
    "pages.dev",
    "workers.dev",
    "fly.dev",
    "uk.com",
    "us.com",
    "eu.com",
    "gb.net",
    "eu.org",
    "service.gov.uk",
    "al.eu.org",
    "asso.eu.org",
    "at.eu.org",
    "au.eu.org",
    "be.eu.org",
    "bg.eu.org",
    "ca.eu.org",
    "cd.eu.org",
    "ch.eu.org",
    "cn.eu.org",
    "cy.eu.org",
    "cz.eu.org",
    "de.eu.org",
    "dk.eu.org",
    "edu.eu.org",
    "ee.eu.org",
    "es.eu.org",
    "fi.eu.org",
    "fr.eu.org",
    "gr.eu.org",
    "hr.eu.org",
    "hu.eu.org",
    "ie.eu.org",
    "il.eu.org",
    "in.eu.org",
    "int.eu.org",
    "is.eu.org",
    "it.eu.org",
    "jp.eu.org",
    "kr.eu.org",
    "lt.eu.org",
    "lu.eu.org",
    "lv.eu.org",
    "me.eu.org",
    "mk.eu.org",
    "mt.eu.org",
    "my.eu.org",
    "net.eu.org",
    "ng.eu.org",
    "nl.eu.org",
    "no.eu.org",
    "nz.eu.org",
    "pl.eu.org",
    "pt.eu.org",
    "ro.eu.org",
    "ru.eu.org",
    "se.eu.org",
    "si.eu.org",
    "sk.eu.org",
    "tr.eu.org",
    "uk.eu.org",
    "us.eu.org",
    "australiacentral-01.azurewebsites.net",
    "australiacentral2-01.azurewebsites.net",
    "australiaeast-01.azurewebsites.net",
    "australiasoutheast-01.azurewebsites.net",
    "austriaeast-01.azurewebsites.net",
    "belgiumcentral-01.azurewebsites.net",
    "brazilsouth-01.azurewebsites.net",
    "brazilsoutheast-01.azurewebsites.net",
    "canadacentral-01.azurewebsites.net",
    "canadaeast-01.azurewebsites.net",
    "centralindia-01.azurewebsites.net",
    "centralus-01.azurewebsites.net",
    "centraluseuap-01.azurewebsites.net",
    "chilecentral-01.azurewebsites.net",
    "denmarkeast-01.azurewebsites.net",
    "eastasia-01.azurewebsites.net",
    "eastasiastage-01.azurewebsites.net",
    "eastus-01.azurewebsites.net",
    "eastus2-01.azurewebsites.net",
    "eastus2euap-01.azurewebsites.net",
    "eastus3-01.azurewebsites.net",
    "francecentral-01.azurewebsites.net",
    "francesouth-01.azurewebsites.net",
    "germanynorth-01.azurewebsites.net",
    "germanywestcentral-01.azurewebsites.net",
    "indiasouthcentral-01.azurewebsites.net",
    "indonesiacentral-01.azurewebsites.net",
    "israelcentral-01.azurewebsites.net",
    "israelnorthwest-01.azurewebsites.net",
    "italynorth-01.azurewebsites.net",
    "japaneast-01.azurewebsites.net",
    "japanwest-01.azurewebsites.net",
    "jioindiacentral-01.azurewebsites.net",
    "jioindiawest-01.azurewebsites.net",
    "koreacentral-01.azurewebsites.net",
    "koreasouth-01.azurewebsites.net",
    "malaysiawest-01.azurewebsites.net",
    "mexicocentral-01.azurewebsites.net",
    "newzealandnorth-01.azurewebsites.net",
    "northcentralus-01.azurewebsites.net",
    "northcentralusstage-01.azurewebsites.net",
    "northeastus5-01.azurewebsites.net",
    "northeurope-01.azurewebsites.net",
    "norwayeast-01.azurewebsites.net",
    "norwaywest-01.azurewebsites.net",
    "polandcentral-01.azurewebsites.net",
    "qatarcentral-01.azurewebsites.net",
    "southafricanorth-01.azurewebsites.net",
    "southafricawest-01.azurewebsites.net",
    "southcentralus-01.azurewebsites.net",
    "southcentralus2-01.azurewebsites.net",
    "southeastasia-01.azurewebsites.net",
    "southeastus5-01.azurewebsites.net",
    "southindia-01.azurewebsites.net",
    "spaincentral-01.azurewebsites.net",
    "swedencentral-01.azurewebsites.net",
    "swedensouth-01.azurewebsites.net",
    "switzerlandnorth-01.azurewebsites.net",
    "switzerlandwest-01.azurewebsites.net",
    "taiwannorth-01.azurewebsites.net",
    "taiwannorthwest-01.azurewebsites.net",
    "uaecentral-01.azurewebsites.net",
    "uaenorth-01.azurewebsites.net",
    "uksouth-01.azurewebsites.net",
    "ukwest-01.azurewebsites.net",
    "westcentralus-01.azurewebsites.net",
    "westeurope-01.azurewebsites.net",
    "westindia-01.azurewebsites.net",
    "westus-01.azurewebsites.net",
    "westus2-01.azurewebsites.net",
    "westus3-01.azurewebsites.net",
    // Dynamic-DNS and free-subdomain services (#1257): every rule of these
    // provider blocks of the private section, in the list's order, under a
    // TLD we list or not. `data/psl-hosting-excerpt.dat` holds the blocks
    // (rules verbatim, submitter lines dropped), and
    // `every_dynamic_dns_rule_is_a_hosting_suffix` checks this list against it.
    // DuckDNS
    "duckdns.org",
    // No-IP.com
    "mmafan.biz",
    "myftp.biz",
    "no-ip.biz",
    "no-ip.ca",
    "fantasyleague.cc",
    "gotdns.ch",
    "3utilities.com",
    "blogsyte.com",
    "ciscofreak.com",
    "damnserver.com",
    "ddnsking.com",
    "ditchyourip.com",
    "dnsiskinky.com",
    "dynns.com",
    "geekgalaxy.com",
    "health-carereform.com",
    "homesecuritymac.com",
    "homesecuritypc.com",
    "myactivedirectory.com",
    "mysecuritycamera.com",
    "myvnc.com",
    "net-freaks.com",
    "onthewifi.com",
    "point2this.com",
    "quicksytes.com",
    "securitytactics.com",
    "servebeer.com",
    "servecounterstrike.com",
    "serveexchange.com",
    "serveftp.com",
    "servegame.com",
    "servehalflife.com",
    "servehttp.com",
    "servehumour.com",
    "serveirc.com",
    "servemp3.com",
    "servep2p.com",
    "servepics.com",
    "servequake.com",
    "servesarcasm.com",
    "stufftoread.com",
    "unusualperson.com",
    "workisboring.com",
    "dvrcam.info",
    "ilovecollege.info",
    "no-ip.info",
    "brasilia.me",
    "ddns.me",
    "dnsfor.me",
    "hopto.me",
    "loginto.me",
    "noip.me",
    "webhop.me",
    "bounceme.net",
    "ddns.net",
    "eating-organic.net",
    "mydissent.net",
    "myeffect.net",
    "mymediapc.net",
    "mypsx.net",
    "mysecuritycamera.net",
    "nhlfan.net",
    "no-ip.net",
    "pgafan.net",
    "privatizehealthinsurance.net",
    "redirectme.net",
    "serveblog.net",
    "serveminecraft.net",
    "sytes.net",
    "cable-modem.org",
    "collegefan.org",
    "couchpotatofries.org",
    "hopto.org",
    "mlbfan.org",
    "myftp.org",
    "mysecuritycamera.org",
    "nflfan.org",
    "no-ip.org",
    "read-books.org",
    "ufcfan.org",
    "zapto.org",
    "no-ip.co.uk",
    "golffan.us",
    "noip.us",
    "pointto.us",
    // DynDNS.com
    "dyndns.biz",
    "for-better.biz",
    "for-more.biz",
    "for-some.biz",
    "for-the.biz",
    "selfip.biz",
    "webhop.biz",
    "ftpaccess.cc",
    "game-server.cc",
    "myphotos.cc",
    "scrapping.cc",
    "blogdns.com",
    "cechire.com",
    "dnsalias.com",
    "dnsdojo.com",
    "doesntexist.com",
    "dontexist.com",
    "doomdns.com",
    "dyn-o-saur.com",
    "dynalias.com",
    "dyndns-at-home.com",
    "dyndns-at-work.com",
    "dyndns-blog.com",
    "dyndns-free.com",
    "dyndns-home.com",
    "dyndns-ip.com",
    "dyndns-mail.com",
    "dyndns-office.com",
    "dyndns-pics.com",
    "dyndns-remote.com",
    "dyndns-server.com",
    "dyndns-web.com",
    "dyndns-wiki.com",
    "dyndns-work.com",
    "est-a-la-maison.com",
    "est-a-la-masion.com",
    "est-le-patron.com",
    "est-mon-blogueur.com",
    "from-ak.com",
    "from-al.com",
    "from-ar.com",
    "from-ca.com",
    "from-ct.com",
    "from-dc.com",
    "from-de.com",
    "from-fl.com",
    "from-ga.com",
    "from-hi.com",
    "from-ia.com",
    "from-id.com",
    "from-il.com",
    "from-in.com",
    "from-ks.com",
    "from-ky.com",
    "from-ma.com",
    "from-md.com",
    "from-mi.com",
    "from-mn.com",
    "from-mo.com",
    "from-ms.com",
    "from-mt.com",
    "from-nc.com",
    "from-nd.com",
    "from-ne.com",
    "from-nh.com",
    "from-nj.com",
    "from-nm.com",
    "from-nv.com",
    "from-oh.com",
    "from-ok.com",
    "from-or.com",
    "from-pa.com",
    "from-pr.com",
    "from-ri.com",
    "from-sc.com",
    "from-sd.com",
    "from-tn.com",
    "from-tx.com",
    "from-ut.com",
    "from-va.com",
    "from-vt.com",
    "from-wa.com",
    "from-wi.com",
    "from-wv.com",
    "from-wy.com",
    "getmyip.com",
    "gotdns.com",
    "hobby-site.com",
    "homelinux.com",
    "homeunix.com",
    "iamallama.com",
    "is-a-anarchist.com",
    "is-a-blogger.com",
    "is-a-bookkeeper.com",
    "is-a-bulls-fan.com",
    "is-a-caterer.com",
    "is-a-chef.com",
    "is-a-conservative.com",
    "is-a-cpa.com",
    "is-a-cubicle-slave.com",
    "is-a-democrat.com",
    "is-a-designer.com",
    "is-a-doctor.com",
    "is-a-financialadvisor.com",
    "is-a-geek.com",
    "is-a-green.com",
    "is-a-guru.com",
    "is-a-hard-worker.com",
    "is-a-hunter.com",
    "is-a-landscaper.com",
    "is-a-lawyer.com",
    "is-a-liberal.com",
    "is-a-libertarian.com",
    "is-a-llama.com",
    "is-a-musician.com",
    "is-a-nascarfan.com",
    "is-a-nurse.com",
    "is-a-painter.com",
    "is-a-personaltrainer.com",
    "is-a-photographer.com",
    "is-a-player.com",
    "is-a-republican.com",
    "is-a-rockstar.com",
    "is-a-socialist.com",
    "is-a-student.com",
    "is-a-teacher.com",
    "is-a-techie.com",
    "is-a-therapist.com",
    "is-an-accountant.com",
    "is-an-actor.com",
    "is-an-actress.com",
    "is-an-anarchist.com",
    "is-an-artist.com",
    "is-an-engineer.com",
    "is-an-entertainer.com",
    "is-certified.com",
    "is-gone.com",
    "is-into-anime.com",
    "is-into-cars.com",
    "is-into-cartoons.com",
    "is-into-games.com",
    "is-leet.com",
    "is-not-certified.com",
    "is-slick.com",
    "is-uberleet.com",
    "is-with-theband.com",
    "isa-geek.com",
    "isa-hockeynut.com",
    "issmarterthanyou.com",
    "likes-pie.com",
    "likescandy.com",
    "neat-url.com",
    "saves-the-whales.com",
    "selfip.com",
    "sells-for-less.com",
    "sells-for-u.com",
    "servebbs.com",
    "simple-url.com",
    "space-to-rent.com",
    "teaches-yoga.com",
    "writesthisblog.com",
    "ath.cx",
    "fuettertdasnetz.de",
    "isteingeek.de",
    "istmein.de",
    "lebtimnetz.de",
    "leitungsen.de",
    "traeumtgerade.de",
    "barrel-of-knowledge.info",
    "barrell-of-knowledge.info",
    "dyndns.info",
    "for-our.info",
    "groks-the.info",
    "groks-this.info",
    "here-for-more.info",
    "knowsitall.info",
    "selfip.info",
    "webhop.info",
    "forgot.her.name",
    "forgot.his.name",
    "at-band-camp.net",
    "blogdns.net",
    "broke-it.net",
    "buyshouses.net",
    "dnsalias.net",
    "dnsdojo.net",
    "does-it.net",
    "dontexist.net",
    "dynalias.net",
    "dynathome.net",
    "endofinternet.net",
    "from-az.net",
    "from-co.net",
    "from-la.net",
    "from-ny.net",
    "gets-it.net",
    "ham-radio-op.net",
    "homeftp.net",
    "homeip.net",
    "homelinux.net",
    "homeunix.net",
    "in-the-band.net",
    "is-a-chef.net",
    "is-a-geek.net",
    "isa-geek.net",
    "kicks-ass.net",
    "office-on-the.net",
    "podzone.net",
    "scrapper-site.net",
    "selfip.net",
    "sells-it.net",
    "servebbs.net",
    "serveftp.net",
    "thruhere.net",
    "webhop.net",
    "merseine.nu",
    "mine.nu",
    "shacknet.nu",
    "blogdns.org",
    "blogsite.org",
    "boldlygoingnowhere.org",
    "dnsalias.org",
    "dnsdojo.org",
    "doesntexist.org",
    "dontexist.org",
    "doomdns.org",
    "dvrdns.org",
    "dynalias.org",
    "dyndns.org",
    "go.dyndns.org",
    "home.dyndns.org",
    "endofinternet.org",
    "endoftheinternet.org",
    "from-me.org",
    "game-host.org",
    "gotdns.org",
    "hobby-site.org",
    "homedns.org",
    "homeftp.org",
    "homelinux.org",
    "homeunix.org",
    "is-a-bruinsfan.org",
    "is-a-candidate.org",
    "is-a-celticsfan.org",
    "is-a-chef.org",
    "is-a-geek.org",
    "is-a-knight.org",
    "is-a-linux-user.org",
    "is-a-patsfan.org",
    "is-a-soxfan.org",
    "is-found.org",
    "is-lost.org",
    "is-saved.org",
    "is-very-bad.org",
    "is-very-evil.org",
    "is-very-good.org",
    "is-very-nice.org",
    "is-very-sweet.org",
    "isa-geek.org",
    "kicks-ass.org",
    "misconfused.org",
    "podzone.org",
    "readmyblog.org",
    "selfip.org",
    "sellsyourhome.org",
    "servebbs.org",
    "serveftp.org",
    "servegame.org",
    "stuff-4-sale.org",
    "webhop.org",
    "better-than.tv",
    "dyndns.tv",
    "on-the-web.tv",
    "worse-than.tv",
    "is-by.us",
    "land-4-sale.us",
    "stuff-4-sale.us",
    "dyndns.ws",
    "mypets.ws",
    // Dynu.com
    "1cooldns.com",
    "bumbleshrimp.com",
    "ddnsfree.com",
    "ddnsgeek.com",
    "ddnsguru.com",
    "dynuddns.com",
    "dynuhosting.com",
    "giize.com",
    "gleeze.com",
    "kozow.com",
    "loseyourip.com",
    "ooguy.com",
    "pivohosting.com",
    "theworkpc.com",
    "wiredbladehosting.com",
    "casacam.net",
    "dynu.net",
    "dynuddns.net",
    "mysynology.net",
    "opik.net",
    "spryt.net",
    "accesscam.org",
    "camdvr.org",
    "freeddns.org",
    "mywire.org",
    "roxa.org",
    "webredirect.org",
    "myddns.rocks",
    // dynv6
    "dns.army",
    "v6.army",
    "dns.navy",
    "v6.navy",
    "dynv6.net",
    "v6.rocks",
    // CentralNic
    "za.bz",
    "br.com",
    "cn.com",
    "de.com",
    // "eu.com" is listed above.
    "jpn.com",
    "mex.com",
    "ru.com",
    "sa.com",
    // "uk.com" is listed above.
    // "us.com" is listed above.
    "za.com",
    "com.de",
    // "gb.net" is listed above.
    "hu.net",
    "jp.net",
    "se.net",
    "uk.net",
    "ae.org",
    "com.se",
    // Shopify
    "myshopify.com",
    // ngrok
    "ngrok.app",
    "ngrok-free.app",
    "ngrok.dev",
    "ngrok-free.dev",
    "ngrok.io",
    "ap.ngrok.io",
    "au.ngrok.io",
    "eu.ngrok.io",
    "in.ngrok.io",
    "jp.ngrok.io",
    "sa.ngrok.io",
    "us.ngrok.io",
    "ngrok.pizza",
    "ngrok.pro",
    // AVM
    "myfritz.link",
    "myfritz.net",
    // Securepoint GmbH
    "firewall-gateway.com",
    "firewall-gateway.de",
    "my-gateway.de",
    "my-router.de",
    "spdns.de",
    "spdns.eu",
    "firewall-gateway.net",
    "my-firewall.org",
    "myfirewall.org",
    "spdns.org",
    // GoIP DNS Services
    "goip.de",
    // ddnss.de
    "ddnss.de",
    "dyn.ddnss.de",
    "dyndns.ddnss.de",
    "dyn-ip24.de",
    "dyndns1.de",
    "home-webserver.de",
    "dyn.home-webserver.de",
    "myhome-server.de",
    "ddnss.org",
];

/// Hosting suffixes whose tenants can sit more than one label below them,
/// because the Public Suffix List names deeper suffixes there too
/// (`*.run.app`, `s3.us-east-1.amazonaws.com`, `us-east-1.elasticbeanstalk.com`,
/// `*.compute.herokuapp.com`, `*.r.appspot.com`, `*.p.azurewebsites.net`)
/// that we don't list one by one. Below one of these we can't tell where a
/// tenant starts, so every host is apart: the sender checks treat each host
/// as its own organisation, and an entered host covers only itself (#1191).
/// Each sits at or under an entry in [`HOSTING_SUFFIXES`]. `eu.org` and
/// `azurewebsites.net` aren't here: their deeper suffixes are listed in
/// [`HOSTING_SUFFIXES`] (#1250 review).
pub const NESTED_HOSTING_SUFFIXES: &[&str] = &[
    "compute.herokuapp.com",
    "p.azurewebsites.net",
    "amazonaws.com",
    "elasticbeanstalk.com",
    "r.appspot.com",
    "run.app",
];

/// Whether `d` (lowercase, no trailing dot) sits strictly below a suffix in
/// [`NESTED_HOSTING_SUFFIXES`], on whole labels.
pub fn under_nested_hosting(d: &str) -> bool {
    NESTED_HOSTING_SUFFIXES
        .iter()
        .any(|s| d.strip_suffix(s).is_some_and(|rest| rest.ends_with('.')))
}

/// The longest suffix in [`HOSTING_SUFFIXES`] that `d` (lowercase, no
/// trailing dot) is or sits under, matching whole labels only:
/// `evilherokuapp.com` and `herokuapp.com.evil.example` aren't under
/// `herokuapp.com`.
pub fn hosting_suffix_of(d: &str) -> Option<&'static str> {
    HOSTING_SUFFIXES
        .iter()
        .copied()
        .filter(|s| d == *s || d.strip_suffix(s).is_some_and(|rest| rest.ends_with('.')))
        .max_by_key(|s| s.len())
}

/// Whether `host` (any case, one trailing dot allowed) is itself a public
/// suffix we list: a TLD in [`SINGLE_LABEL_TLDS`], a suffix in
/// [`TWO_LABEL_SUFFIXES`] or a hosting suffix in [`HOSTING_SUFFIXES`] or
/// [`NESTED_HOSTING_SUFFIXES`]. Entering one never covers the names below
/// it (#1191).
pub fn is_listed_suffix(host: &str) -> bool {
    let d = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let d = d.as_str();
    SINGLE_LABEL_TLDS.contains(&d)
        || TWO_LABEL_SUFFIXES.contains(&d)
        || HOSTING_SUFFIXES.contains(&d)
        || NESTED_HOSTING_SUFFIXES.contains(&d)
}

/// Second-level labels that registries use as public suffixes under a
/// country's two-letter TLD (`com.pl`, `co.il`, `gov.au`, `ac.jp`, `go.jp`).
/// A fixed list, not "any short label": `dhl.de` or `ibm.fr` are registrants,
/// not suffixes. `web` is left out on purpose: `web.de` is a registrant (a
/// large mail provider).
pub const GENERIC_SECOND_LABELS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "ac", "co", "ne", "or", "go", "gob", "nom", "id",
    "ltd", "sch", "gv", "info", "biz",
];

/// Whether `suffix` (two labels, any case, no trailing dot) is a multi-part
/// public suffix: listed in [`TWO_LABEL_SUFFIXES`], or a generic
/// second-level label under a two-letter TLD.
pub fn is_multi_part_suffix(suffix: &str) -> bool {
    let s = suffix.to_ascii_lowercase();
    let Some((sld, tld)) = s.split_once('.') else {
        return false;
    };
    if tld.contains('.') {
        return false;
    }
    TWO_LABEL_SUFFIXES.contains(&s.as_str())
        || (tld.len() == 2
            && tld.bytes().all(|b| b.is_ascii_lowercase())
            && GENERIC_SECOND_LABELS.contains(&sld))
}

/// Whether `d` (any case, one trailing dot allowed) is a public suffix by
/// our own lists alone: [`is_listed_suffix`], a generic second label under
/// a two-letter TLD ([`is_multi_part_suffix`]: `org.de`, `com.nl`), or a
/// name below a nested hosting suffix ([`under_nested_hosting`]). The one
/// rule `mailcrane-core`'s autoconfig and Sieve gates and
/// `mailcrane-jmap`'s credentials gate share (#1695).
pub fn is_hand_listed_suffix(d: &str) -> bool {
    let d = d.strip_suffix('.').unwrap_or(d).to_ascii_lowercase();
    is_listed_suffix(&d) || is_multi_part_suffix(&d) || under_nested_hosting(&d)
}

/// The registrable domain of `host`, lowercase and without a trailing dot,
/// but only when the public suffix above it is positively known (#1172): a
/// name directly under a TLD in [`SINGLE_LABEL_TLDS`], or directly under a
/// suffix in [`TWO_LABEL_SUFFIXES`]. `None` for anything else: an IP
/// address, a bare suffix, an empty label, a suffix we don't know, which
/// may hide more labels (`a.biz.pl` is a registrant, not part of `biz.pl`),
/// or a name at or under a shared hosting suffix (#1191): there it fails
/// closed rather than name `tenant.suffix`, because some suffixes nest
/// deeper (`bucket.s3.amazonaws.com`).
pub fn known_registrable_domain(host: &str) -> Option<String> {
    let d = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if d.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok()
    {
        return None;
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    if hosting_suffix_of(&d).is_some() {
        return None;
    }
    let n = labels.len();
    let last = |k: usize| labels.get(n.checked_sub(k)?..).map(|l| l.join("."));
    if last(2).is_some_and(|s| TWO_LABEL_SUFFIXES.contains(&s.as_str())) {
        return last(3);
    }
    if last(1).is_some_and(|t| SINGLE_LABEL_TLDS.contains(&t.as_str())) {
        return last(2);
    }
    None
}

#[cfg(test)]
mod org_tests {
    use super::*;

    /// #1695: the one hand rule the autoconfig, Sieve and JMAP gates share.
    #[test]
    fn hand_listed_suffixes() {
        for yes in [
            "org.de",
            "ORG.DE",
            "org.de.",
            "com.nl",
            "co.uk",
            "herokuapp.com",
            "x.a.run.app",
            "de",
        ] {
            assert!(is_hand_listed_suffix(yes), "{yes}");
        }
        for no in [
            "alice.org.de",
            "web.de",
            "example.com",
            "alice.herokuapp.com",
            "org.example",
        ] {
            assert!(!is_hand_listed_suffix(no), "{no}");
        }
    }

    /// #1172: a registrable domain only under a suffix we positively know.
    #[test]
    fn registrable_domains_only_under_known_suffixes() {
        let r = |h: &str| known_registrable_domain(h);
        assert_eq!(r("jmap.Example.COM.").as_deref(), Some("example.com"));
        assert_eq!(r("example.com").as_deref(), Some("example.com"));
        assert_eq!(r("a.b.example.co.uk").as_deref(), Some("example.co.uk"));
        assert_eq!(r("mail.dhl.de").as_deref(), Some("dhl.de"));
        // A bare suffix, an unknown suffix, unknown TLDs, IPs and malformed names.
        for none in [
            "com",
            "co.uk",
            "api.a.biz.pl",
            "a.biz.pl",
            "a.xx.yy",
            "x.a.ca.us",
            "x.a.com.pl",
            "api.id.me",
            "www.fastmail.fr",
            "localhost",
            "10.0.0.1",
            "[::1]",
            "",
            ".",
            "a..com",
            "example.com..",
        ] {
            assert_eq!(r(none), None, "{none}");
        }
    }

    proptest::proptest! {
        /// #1169, #1172: for every listed suffix S and labels a != b, x.a.S
        /// is a.S's, and y.b.S is another registrant's. Under a suffix we
        /// don't list (a generic label under `.pl`), there's no answer.
        #[test]
        fn registrants_under_a_suffix_differ(
            i in 0usize..64,
            a in "[a-z0-9]{1,12}",
            b in "[a-z0-9]{1,12}",
            x in "[a-z0-9]{1,12}",
            y in "[a-z0-9]{1,12}",
        ) {
            match TWO_LABEL_SUFFIXES.get(i).or(SINGLE_LABEL_TLDS.get(i.saturating_sub(TWO_LABEL_SUFFIXES.len()))) {
                Some(s) => {
                    // `uk.com`, `web.app`: a hosting suffix is no registrant (#1191).
                    let (sa, sb) = (format!("{a}.{s}"), format!("{b}.{s}"));
                    proptest::prop_assume!(hosting_suffix_of(&sa).is_none() && hosting_suffix_of(&sb).is_none());
                    let ra = known_registrable_domain(&format!("{x}.{a}.{s}"));
                    proptest::prop_assert_eq!(ra.clone(), Some(format!("{a}.{s}")));
                    if a != b {
                        proptest::prop_assert_ne!(ra, known_registrable_domain(&format!("{y}.{b}.{s}")));
                    }
                }
                None => {
                    for sld in ["com", "biz", "co", "gov"] {
                        proptest::prop_assert_eq!(
                            known_registrable_domain(&format!("{x}.{a}.{sld}.pl")),
                            None
                        );
                    }
                }
            }
        }
    }

    /// #1191: the hosting list is well formed, and each entry sits under a
    /// suffix we know (anywhere else it would be dead weight), or is a
    /// dynamic-DNS rule from the excerpt, listed for `auth::org_domain`
    /// (#1259 review).
    #[test]
    fn hosting_suffixes_are_well_formed() {
        let excerpt = super::dynamic_dns_tests::excerpt_rules();
        let mut seen = std::collections::HashSet::new();
        for s in HOSTING_SUFFIXES {
            assert_eq!(*s, s.to_ascii_lowercase(), "{s}");
            assert!(seen.insert(*s), "duplicate {s}");
            let labels: Vec<&str> = s.split('.').collect();
            assert!(
                labels.len() >= 2 && labels.iter().all(|l| !l.is_empty()),
                "{s}"
            );
            let n = labels.len();
            let under = SINGLE_LABEL_TLDS.contains(&labels[n - 1])
                || TWO_LABEL_SUFFIXES.contains(&labels[n - 2..].join(".").as_str());
            assert!(
                under || excerpt.contains(s),
                "{s} isn't under a known suffix nor a dynamic-DNS rule"
            );
        }
    }

    /// #1191: no registrable domain at or under a hosting suffix; lookalikes
    /// that aren't under one on a whole label are ordinary names.
    #[test]
    fn hosting_suffixes_have_no_registrable_domain() {
        let r = |h: &str| known_registrable_domain(h);
        for none in [
            "x.alice.herokuapp.com",
            "alice.herokuapp.com",
            "herokuapp.com",
            "Alice.HerokuApp.COM.",
            "bucket.s3.amazonaws.com",
            "x.compute-1.amazonaws.com",
            "x.us-east-1.elasticbeanstalk.com",
            "a.service.gov.uk",
            "alice.pages.dev",
            "xn--bcher-kva.web.app",
            "192-0-2-1.herokuapp.com",
        ] {
            assert_eq!(r(none), None, "{none}");
        }
        assert_eq!(
            r("a.evilherokuapp.com").as_deref(),
            Some("evilherokuapp.com")
        );
        assert_eq!(
            r("herokuapp.com.evil.example").as_deref(),
            None,
            "unknown TLD, as before"
        );
        assert_eq!(r("api.herokuapp.com.evil.com").as_deref(), Some("evil.com"));
        assert_eq!(r("www.dvla.gov.uk").as_deref(), Some("dvla.gov.uk"));
        assert_eq!(
            hosting_suffix_of("x.s3.amazonaws.com"),
            Some("s3.amazonaws.com")
        );
        assert_eq!(hosting_suffix_of("evilherokuapp.com"), None);
    }

    /// #1191: listed suffixes, in any case and with one trailing dot.
    #[test]
    fn listed_suffixes_are_recognised() {
        for yes in [
            "com",
            "co.uk",
            "herokuapp.com",
            "HerokuApp.com.",
            "service.gov.uk",
        ] {
            assert!(is_listed_suffix(yes), "{yes}");
        }
        for no in ["example.com", "alice.herokuapp.com", "biz.pl", "", "."] {
            assert!(!is_listed_suffix(no), "{no}");
        }
    }

    proptest::proptest! {
        /// #1191: under every hosting suffix S, no name has a registrable
        /// domain, however deep.
        #[test]
        fn nothing_under_a_hosting_suffix_is_registrable(
            s in proptest::sample::select(HOSTING_SUFFIXES),
            a in "[a-z0-9]{1,12}",
            x in "[a-z0-9]{1,12}",
        ) {
            let host = format!("{x}.{a}.{s}");
            proptest::prop_assert_eq!(known_registrable_domain(&host), None);
        }
    }
}

#[cfg(test)]
mod dynamic_dns_tests {
    use super::*;

    /// Provider blocks from the Public Suffix List's private section
    /// (#1257), with the list's licence header and version lines; the
    /// rules are verbatim, the submitters' names and addresses are dropped
    /// (AGENTS.md §4.1, #1259 review).
    const EXCERPT: &str = include_str!("../data/psl-hosting-excerpt.dat");

    /// Rules in the excerpt, per block at version 2026-12-02: DuckDNS 1,
    /// No-IP.com 85, DynDNS.com 279, Dynu.com 28, dynv6 6, CentralNic 20,
    /// Shopify 1, ngrok 14, AVM 2, Securepoint 10, GoIP 1, ddnss.de 9. A
    /// truncated or edited paste changes it.
    const RULES: usize = 456;

    /// Of those, the rules under a TLD or suffix we list.
    const RULES_UNDER_KNOWN_SUFFIX: usize = 406;

    /// The excerpt's rules, in order.
    pub(super) fn excerpt_rules() -> Vec<&'static str> {
        EXCERPT
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .filter_map(|l| l.split_whitespace().next())
            .collect()
    }

    fn under_known_suffix(rule: &str) -> bool {
        let labels: Vec<&str> = rule.split('.').collect();
        let n = labels.len();
        SINGLE_LABEL_TLDS.contains(&labels[n - 1])
            || (n >= 2 && TWO_LABEL_SUFFIXES.contains(&labels[n - 2..].join(".").as_str()))
    }

    /// #1257, #1259 review: every rule of those blocks is a hosting suffix,
    /// under a TLD we list or not, so no two tenants under it are one
    /// registrant or one organisation.
    #[test]
    fn every_dynamic_dns_rule_is_a_hosting_suffix() {
        assert!(
            EXCERPT
                .lines()
                .any(|l| l.starts_with("// VERSION: 2026-12-02_10-00-59_UTC")),
            "the excerpt names its version"
        );
        assert!(
            !EXCERPT.contains('@') && !EXCERPT.contains("Submitted by"),
            "no submitter names or addresses"
        );
        let rules = excerpt_rules();
        for rule in &rules {
            assert!(
                !rule.starts_with('*') && !rule.starts_with('!'),
                "{rule}: a wildcard or exception rule needs NESTED_HOSTING_SUFFIXES"
            );
            assert!(HOSTING_SUFFIXES.contains(rule), "{rule} isn't listed");
            assert!(is_listed_suffix(rule), "{rule}");
            assert_eq!(hosting_suffix_of(&format!("x.{rule}")), Some(*rule));
            let tenant = format!("x.{rule}");
            assert_eq!(known_registrable_domain(&tenant), None, "{tenant}");
        }
        assert_eq!(rules.len(), RULES, "rules in the excerpt");
        let known = rules.iter().filter(|r| under_known_suffix(r)).count();
        assert_eq!(
            known, RULES_UNDER_KNOWN_SUFFIX,
            "rules under a known suffix"
        );
    }

    /// #1257: tenants of a dynamic-DNS or free-subdomain suffix have no
    /// registrable domain; lookalikes off a label boundary still do.
    #[test]
    fn dynamic_dns_tenants_have_no_registrable_domain() {
        let r = |h: &str| known_registrable_domain(h);
        for none in [
            "mail.alice.duckdns.org",
            "Alice.DuckDNS.org.",
            "x.alice.ddns.net",
            "shop.myshopify.com",
            "a.uk.net",
            "a.za.com",
            "x.a.com.de",
            "x.a.go.dyndns.org",
            "mail.home.myfritz.net",
            "xn--bcher-kva.duckdns.org",
        ] {
            assert_eq!(r(none), None, "{none}");
        }
        for yes in ["duckdns.org", "DuckDNS.ORG.", "go.dyndns.org", "com.de"] {
            assert!(is_listed_suffix(yes), "{yes}");
        }
        assert_eq!(r("a.evilduckdns.org").as_deref(), Some("evilduckdns.org"));
        assert_eq!(r("duckdns.org.evil.com").as_deref(), Some("evil.com"));
        // The longest suffix wins: `alice` is a tenant of `go.dyndns.org`.
        assert_eq!(
            hosting_suffix_of("alice.go.dyndns.org"),
            Some("go.dyndns.org")
        );
        // `mooo.com` isn't in the Public Suffix List: a known gap.
        assert!(!is_listed_suffix("mooo.com"));
    }
}

#[cfg(test)]
mod nested_tests {
    use super::*;

    /// #1191: every nested suffix is at or under a hosting suffix.
    #[test]
    fn nested_hosting_suffixes_are_hosting_suffixes() {
        for s in NESTED_HOSTING_SUFFIXES {
            assert!(hosting_suffix_of(s).is_some(), "{s}");
        }
        assert!(under_nested_hosting("x.a.run.app"));
        assert!(under_nested_hosting("a.run.app"));
        assert!(!under_nested_hosting("run.app"));
        assert!(!under_nested_hosting("alice.herokuapp.com"));
        assert!(under_nested_hosting("x.y.compute.herokuapp.com"));
        assert!(!under_nested_hosting("a.evilrun.app"));
    }
}
